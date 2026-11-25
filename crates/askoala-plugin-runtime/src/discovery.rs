//! Finds plugin directories (`docs/design.md` section 6.2).

use std::{
    collections::HashSet,
    env,
    path::{Path, PathBuf},
};

use askoala_protocol::manifest::{MANIFEST_FILE, Manifest};

/// Where a plugin directory was found; decides what the manager may do.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Source {
    /// `ASKOALA_PLUGIN_PATH`, for development.
    Development,
    /// `$XDG_DATA_HOME/askoala/plugins`; the only root Askoala installs into.
    User,
    /// `$XDG_DATA_DIRS/*/askoala/plugins`, managed by the package manager.
    System,
}

impl Source {
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Development => "development",
            Self::User => "user",
            Self::System => "system",
        }
    }
}

#[derive(Clone, Debug)]
pub struct Discovered {
    pub dir: PathBuf,
    pub manifest: Manifest,
    pub source: Source,
}

#[derive(Clone, Debug, Default)]
pub struct Discovery {
    pub plugins: Vec<Discovered>,
    /// Directories that were skipped, with the reason.
    pub problems: Vec<(PathBuf, String)>,
}

/// Directory Askoala installs plugins into.
#[must_use]
pub fn user_root(user_data_dir: &Path) -> PathBuf {
    user_data_dir.join("plugins")
}

/// Search roots in priority order: `ASKOALA_PLUGIN_PATH`, then
/// `$XDG_DATA_HOME/askoala/plugins`, then each `$XDG_DATA_DIRS` entry.
#[must_use]
pub fn search_roots(user_data_dir: &Path) -> Vec<(PathBuf, Source)> {
    let mut roots: Vec<(PathBuf, Source)> = env::var_os("ASKOALA_PLUGIN_PATH")
        .map(|value| {
            env::split_paths(&value)
                .map(|dir| (dir, Source::Development))
                .collect()
        })
        .unwrap_or_default();
    roots.push((user_root(user_data_dir), Source::User));
    let data_dirs = env::var_os("XDG_DATA_DIRS")
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| "/usr/local/share:/usr/share".into());
    roots.extend(
        env::split_paths(&data_dirs)
            .filter(|dir| dir.is_absolute())
            .map(|dir| (dir.join("askoala/plugins"), Source::System)),
    );
    roots
}

/// Loads every `<root>/<dir>/plugin.toml`. The first plugin with an id wins;
/// ids in `reserved` (built-in commands) are refused. Names starting with a
/// dot are skipped: the installer keeps its store and staging there.
#[must_use]
pub fn discover(roots: &[(PathBuf, Source)], reserved: &[String]) -> Discovery {
    let mut discovery = Discovery::default();
    let mut seen: HashSet<String> = reserved.iter().cloned().collect();
    for (root, source) in roots {
        let Ok(entries) = std::fs::read_dir(root) else {
            continue;
        };
        let mut dirs: Vec<PathBuf> = entries
            .filter_map(Result::ok)
            .filter(|entry| !entry.file_name().as_encoded_bytes().starts_with(b"."))
            .map(|entry| entry.path())
            .filter(|path| path.join(MANIFEST_FILE).is_file())
            .collect();
        dirs.sort();
        for dir in dirs {
            match Manifest::load(&dir) {
                Ok(manifest) if reserved.contains(&manifest.id) => discovery.problems.push((
                    dir,
                    format!("id {} is reserved by a built-in command", manifest.id),
                )),
                Ok(manifest) if !seen.insert(manifest.id.clone()) => discovery.problems.push((
                    dir,
                    format!("id {} is shadowed by an earlier plugin", manifest.id),
                )),
                Ok(manifest) => {
                    if is_executable(&dir.join(&manifest.entrypoint)) {
                        discovery.plugins.push(Discovered {
                            dir,
                            manifest,
                            source: *source,
                        });
                    } else {
                        discovery.problems.push((
                            dir,
                            format!(
                                "entrypoint {} is not executable",
                                manifest.entrypoint.display()
                            ),
                        ));
                    }
                }
                Err(error) => discovery.problems.push((dir, error.to_string())),
            }
        }
    }
    discovery
}

pub(crate) fn is_executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path)
        .is_ok_and(|metadata| metadata.is_file() && metadata.permissions().mode() & 0o111 != 0)
}

#[cfg(test)]
mod tests {
    use std::{os::unix::fs::PermissionsExt, path::Path};

    use super::{Source, discover};

    fn plugin(root: &Path, dir: &str, id: &str, executable: bool) {
        let dir = root.join(dir);
        std::fs::create_dir_all(dir.join("bin")).unwrap();
        std::fs::write(
            dir.join("plugin.toml"),
            format!(
                "manifest_version = 1\nid = \"{id}\"\nname = \"{id}\"\nversion = \"1\"\nprotocol = 1\nentrypoint = \"bin/run\"\n[[commands]]\nid = \"main\"\nname = \"Main\"\n"
            ),
        )
        .unwrap();
        let bin = dir.join("bin/run");
        std::fs::write(&bin, "#!/bin/sh\n").unwrap();
        let mode = if executable { 0o755 } else { 0o644 };
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(mode)).unwrap();
    }

    #[test]
    fn earlier_roots_win_and_problems_are_reported() {
        let first = tempfile::tempdir().unwrap();
        let second = tempfile::tempdir().unwrap();
        plugin(first.path(), "a", "alpha", true);
        plugin(second.path(), "a", "alpha", true);
        plugin(second.path(), "b", "launch", true);
        plugin(second.path(), "c", "noexec", false);
        std::fs::create_dir_all(second.path().join("d")).unwrap();
        std::fs::write(second.path().join("d/plugin.toml"), "id = 3").unwrap();

        std::fs::create_dir_all(second.path().join(".store")).unwrap();
        plugin(second.path(), ".staging", "hidden", true);
        let found = discover(
            &[
                (first.path().to_owned(), Source::Development),
                (second.path().to_owned(), Source::User),
            ],
            &["launch".to_owned()],
        );
        assert_eq!(found.plugins.len(), 1);
        assert!(found.plugins[0].dir.starts_with(first.path()));
        assert_eq!(found.plugins[0].source, Source::Development);
        assert_eq!(found.problems.len(), 4);
    }
}
