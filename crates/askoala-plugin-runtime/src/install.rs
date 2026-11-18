//! Installs plugin packages into `$XDG_DATA_HOME/askoala/plugins`
//! (`docs/design.md` section 6.2).
//!
//! A package is a plugin directory or a `.tar.gz` of one, optionally under a
//! single top-level directory. It is unpacked into `.staging-*` next to the
//! installed plugins, validated, then moved to `.store/<id>-<version>-<n>`.
//! `<id>` is a symlink into the store, replaced with one `rename`, so a
//! concurrent discovery sees either the old or the new version.

use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read},
    os::unix::fs::{OpenOptionsExt, PermissionsExt, symlink},
    path::{Component, Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

use askoala_protocol::manifest::{MANIFEST_FILE, Manifest};
use thiserror::Error;
use tracing::{info, warn};

use crate::discovery::is_executable;

/// Packages larger than this are refused, compressed or not.
pub const MAX_PACKAGE_BYTES: u64 = 256 * 1024 * 1024;
pub const MAX_PACKAGE_FILES: usize = 10_000;
const STORE_DIR: &str = ".store";
/// Leftovers younger than this may belong to a running install.
const LEFTOVER_AGE: std::time::Duration = std::time::Duration::from_secs(600);

#[derive(Debug, Error)]
pub enum InstallError {
    #[error("{0}: {1}")]
    Io(String, io::Error),
    #[error("unsafe path in package: {0}")]
    UnsafePath(String),
    #[error("package contains {kind} {path}; only regular files and directories are allowed")]
    UnsupportedEntry { kind: String, path: String },
    #[error("package exceeds {MAX_PACKAGE_FILES} files")]
    TooManyFiles,
    #[error("package exceeds {} MiB", MAX_PACKAGE_BYTES / 1024 / 1024)]
    TooLarge,
    #[error("no {MANIFEST_FILE} at the package root")]
    NoManifest,
    #[error("{0}")]
    Manifest(String),
    #[error("id {0} is reserved by a built-in command")]
    Reserved(String),
    #[error("entrypoint {0} is missing or not executable")]
    NotExecutable(String),
    #[error("{0} is not installed in the user plugin directory")]
    NotInstalled(String),
}

fn io_error(context: impl std::fmt::Display) -> impl FnOnce(io::Error) -> InstallError {
    let context = context.to_string();
    move |error| InstallError::Io(context, error)
}

/// Removes the staging directory when dropped.
#[derive(Debug)]
struct Staging(PathBuf);

impl Drop for Staging {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// An unpacked, validated package waiting for [`Prepared::commit`]. Dropping
/// it removes the staging directory.
#[derive(Debug)]
pub struct Prepared {
    manifest: Manifest,
    /// The package root inside `_staging`.
    root: PathBuf,
    user_root: PathBuf,
    _staging: Staging,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Installed {
    pub manifest: Manifest,
    pub dir: PathBuf,
    /// Version that was replaced, if any.
    pub previous: Option<String>,
}

/// Unpacks and validates `source` (a directory or `.tar.gz`/`.tgz`).
///
/// # Errors
///
/// Fails on unsafe or oversized packages, invalid manifests, reserved ids
/// and missing entrypoints.
pub fn prepare(
    source: &Path,
    user_root: &Path,
    reserved: &[String],
) -> Result<Prepared, InstallError> {
    fs::create_dir_all(user_root).map_err(io_error(user_root.display()))?;
    let staging = Staging(user_root.join(format!(".staging-{}", nonce())));
    fs::create_dir(&staging.0).map_err(io_error(staging.0.display()))?;
    let mut budget = Budget::default();
    if source.is_dir() {
        copy_dir(source, &staging.0, &mut budget)?;
    } else {
        unpack_tar_gz(source, &staging.0, &mut budget)?;
    }
    let root = package_root(&staging.0)?;
    let manifest =
        Manifest::load(&root).map_err(|error| InstallError::Manifest(error.to_string()))?;
    if reserved.contains(&manifest.id) {
        return Err(InstallError::Reserved(manifest.id));
    }
    if !is_executable(&root.join(&manifest.entrypoint)) {
        return Err(InstallError::NotExecutable(
            manifest.entrypoint.display().to_string(),
        ));
    }
    Ok(Prepared {
        manifest,
        root,
        user_root: user_root.to_owned(),
        _staging: staging,
    })
}

impl Prepared {
    #[must_use]
    pub fn manifest(&self) -> &Manifest {
        &self.manifest
    }

    /// Moves the package into the store and points `<id>` at it.
    ///
    /// # Errors
    ///
    /// Fails when the store cannot be written; the previous version, if
    /// any, stays installed.
    pub fn commit(self) -> Result<Installed, InstallError> {
        let id = self.manifest.id.clone();
        let store = self.user_root.join(STORE_DIR);
        fs::create_dir_all(&store).map_err(io_error(store.display()))?;
        let name = format!("{id}-{}-{}", file_safe(&self.manifest.version), nonce());
        let target = store.join(&name);
        fs::rename(&self.root, &target).map_err(io_error(target.display()))?;

        let destination = self.user_root.join(&id);
        let previous_dir = installed_dir(&self.user_root, &id);
        let previous = previous_dir
            .as_deref()
            .and_then(|dir| Manifest::load(dir).ok())
            .map(|manifest| manifest.version);
        let link = self.user_root.join(format!(".link-{}", nonce()));
        symlink(Path::new(STORE_DIR).join(&name), &link).map_err(io_error(link.display()))?;

        // A plain directory (older development installs) cannot be replaced
        // by rename; move it aside first.
        let mut leftover = None;
        if fs::symlink_metadata(&destination).is_ok_and(|meta| meta.is_dir()) {
            let aside = self.user_root.join(format!(".old-{}", nonce()));
            fs::rename(&destination, &aside).map_err(io_error(destination.display()))?;
            leftover = Some(aside);
        } else if let Some(dir) = previous_dir.filter(|dir| dir.starts_with(&store)) {
            leftover = Some(dir);
        }
        if let Err(error) = fs::rename(&link, &destination) {
            let _ = fs::remove_file(&link);
            return Err(io_error(destination.display())(error));
        }
        if let Some(dir) = leftover
            && let Err(error) = fs::remove_dir_all(&dir)
        {
            warn!(dir = %dir.display(), %error, "cannot remove the previous version");
        }
        info!(plugin = %id, version = %self.manifest.version, ?previous, "installed plugin");
        Ok(Installed {
            manifest: self.manifest,
            dir: destination,
            previous,
        })
    }
}

/// Removes `<id>` from the user plugin directory. Store directories are
/// deleted; a symlink pointing elsewhere (a development checkout) is only
/// unlinked.
///
/// # Errors
///
/// Fails when the plugin is not installed there or cannot be removed.
pub fn uninstall(user_root: &Path, id: &str) -> Result<(), InstallError> {
    let destination = user_root.join(id);
    let meta = fs::symlink_metadata(&destination)
        .map_err(|_| InstallError::NotInstalled(id.to_owned()))?;
    if meta.is_symlink() {
        let target = installed_dir(user_root, id);
        fs::remove_file(&destination).map_err(io_error(destination.display()))?;
        if let Some(target) = target.filter(|dir| dir.starts_with(user_root.join(STORE_DIR))) {
            fs::remove_dir_all(&target).map_err(io_error(target.display()))?;
        }
    } else if meta.is_dir() {
        fs::remove_dir_all(&destination).map_err(io_error(destination.display()))?;
    } else {
        return Err(InstallError::NotInstalled(id.to_owned()));
    }
    info!(plugin = id, "uninstalled plugin");
    Ok(())
}

/// Removes staging and store directories nothing points at, left behind by
/// an interrupted install. Recent ones may belong to an install running in
/// another process and are kept.
pub fn clean(user_root: &Path) {
    let Ok(entries) = fs::read_dir(user_root) else {
        return;
    };
    let mut live = Vec::new();
    for entry in entries.filter_map(Result::ok) {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        let stale = || is_stale(&entry.path());
        if (name.starts_with(".staging-") || name.starts_with(".old-")) && stale() {
            let _ = fs::remove_dir_all(entry.path());
        } else if name.starts_with(".link-") && stale() {
            let _ = fs::remove_file(entry.path());
        } else if let Some(dir) = installed_dir(user_root, &name) {
            live.push(dir);
        }
    }
    let Ok(stored) = fs::read_dir(user_root.join(STORE_DIR)) else {
        return;
    };
    for entry in stored.filter_map(Result::ok) {
        if !live.contains(&entry.path()) && is_stale(&entry.path()) {
            let _ = fs::remove_dir_all(entry.path());
        }
    }
}

fn is_stale(path: &Path) -> bool {
    fs::symlink_metadata(path)
        .and_then(|meta| meta.modified())
        .is_ok_and(|modified| modified.elapsed().is_ok_and(|age| age > LEFTOVER_AGE))
}

/// The directory `<id>` resolves to, without following further links.
fn installed_dir(user_root: &Path, id: &str) -> Option<PathBuf> {
    let destination = user_root.join(id);
    let meta = fs::symlink_metadata(&destination).ok()?;
    if meta.is_symlink() {
        let target = fs::read_link(&destination).ok()?;
        Some(if target.is_absolute() {
            target
        } else {
            user_root.join(target)
        })
    } else {
        meta.is_dir().then_some(destination)
    }
}

/// The manifest's directory: the staging root, or its only subdirectory.
fn package_root(staging: &Path) -> Result<PathBuf, InstallError> {
    if staging.join(MANIFEST_FILE).is_file() {
        return Ok(staging.to_owned());
    }
    let entries: Vec<PathBuf> = fs::read_dir(staging)
        .map_err(io_error(staging.display()))?
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .collect();
    match entries.as_slice() {
        [only] if only.is_dir() && only.join(MANIFEST_FILE).is_file() => Ok(only.clone()),
        _ => Err(InstallError::NoManifest),
    }
}

#[derive(Default)]
struct Budget {
    files: usize,
    bytes: u64,
}

impl Budget {
    fn add_file(&mut self) -> Result<(), InstallError> {
        self.files += 1;
        if self.files > MAX_PACKAGE_FILES {
            return Err(InstallError::TooManyFiles);
        }
        Ok(())
    }

    fn remaining(&self) -> u64 {
        MAX_PACKAGE_BYTES - self.bytes
    }
}

/// Accepts only plain relative paths: no root, no `..`.
fn safe_relative(path: &Path) -> Result<PathBuf, InstallError> {
    let mut clean = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Normal(part) => clean.push(part),
            Component::CurDir => {}
            _ => return Err(InstallError::UnsafePath(path.display().to_string())),
        }
    }
    Ok(clean)
}

/// Plugin files are never setuid or writable by others.
fn file_mode(mode: u32) -> u32 {
    if mode & 0o111 == 0 { 0o644 } else { 0o755 }
}

fn write_file(
    destination: &Path,
    mode: u32,
    reader: &mut impl Read,
    budget: &mut Budget,
) -> Result<(), InstallError> {
    budget.add_file()?;
    if let Some(parent) = destination.parent() {
        fs::create_dir_all(parent).map_err(io_error(parent.display()))?;
    }
    // create_new refuses duplicates and never follows an existing link.
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(file_mode(mode))
        .open(destination)
        .map_err(io_error(destination.display()))?;
    let limit = budget.remaining();
    let written = io::copy(&mut reader.take(limit + 1), &mut file)
        .map_err(io_error(destination.display()))?;
    if written > limit {
        return Err(InstallError::TooLarge);
    }
    budget.bytes += written;
    // umask may have cleared bits; set the intended mode explicitly.
    fs::set_permissions(destination, fs::Permissions::from_mode(file_mode(mode)))
        .map_err(io_error(destination.display()))
}

fn copy_dir(source: &Path, destination: &Path, budget: &mut Budget) -> Result<(), InstallError> {
    let entries = fs::read_dir(source).map_err(io_error(source.display()))?;
    for entry in entries {
        let entry = entry.map_err(io_error(source.display()))?;
        let path = entry.path();
        let meta = fs::symlink_metadata(&path).map_err(io_error(path.display()))?;
        let target = destination.join(entry.file_name());
        if meta.is_dir() {
            fs::create_dir(&target).map_err(io_error(target.display()))?;
            copy_dir(&path, &target, budget)?;
        } else if meta.is_file() {
            let mut file = File::open(&path).map_err(io_error(path.display()))?;
            write_file(&target, meta.permissions().mode(), &mut file, budget)?;
        } else {
            return Err(InstallError::UnsupportedEntry {
                kind: if meta.is_symlink() {
                    "symlink"
                } else {
                    "special file"
                }
                .to_owned(),
                path: path.display().to_string(),
            });
        }
    }
    Ok(())
}

fn unpack_tar_gz(
    source: &Path,
    destination: &Path,
    budget: &mut Budget,
) -> Result<(), InstallError> {
    let file = File::open(source).map_err(io_error(source.display()))?;
    let mut archive = tar::Archive::new(flate2::read::GzDecoder::new(file));
    let entries = archive.entries().map_err(io_error(source.display()))?;
    for entry in entries {
        let mut entry = entry.map_err(io_error(source.display()))?;
        let raw = entry
            .path()
            .map_err(io_error(source.display()))?
            .into_owned();
        let relative = safe_relative(&raw)?;
        let target = destination.join(&relative);
        let kind = entry.header().entry_type();
        if kind.is_dir() {
            budget.add_file()?;
            fs::create_dir_all(&target).map_err(io_error(target.display()))?;
        } else if kind.is_file() {
            if relative.as_os_str().is_empty() {
                return Err(InstallError::UnsafePath(raw.display().to_string()));
            }
            let mode = entry.header().mode().unwrap_or(0o644);
            write_file(&target, mode, &mut entry, budget)?;
        } else {
            return Err(InstallError::UnsupportedEntry {
                kind: format!("{kind:?}").to_lowercase(),
                path: raw.display().to_string(),
            });
        }
    }
    Ok(())
}

fn file_safe(text: &str) -> String {
    text.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '+' | '-') {
                c
            } else {
                '_'
            }
        })
        .collect()
}

fn nonce() -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_nanos());
    format!("{:x}{:x}", std::process::id(), nanos & 0xffff_ffff_ffff)
}
