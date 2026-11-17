//! Collects visible applications from the XDG data directories.

use std::{
    collections::HashSet,
    env,
    path::{Path, PathBuf},
};

use tracing::debug;

use crate::desktop::{DesktopEntry, Locale};

/// Data directories in priority order: `$XDG_DATA_HOME`, then `$XDG_DATA_DIRS`.
#[must_use]
pub fn data_dirs() -> Vec<PathBuf> {
    let home = env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .filter(|dir| dir.is_absolute())
        .or_else(|| env::var_os("HOME").map(|home| PathBuf::from(home).join(".local/share")));
    let system = env::var_os("XDG_DATA_DIRS")
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| "/usr/local/share:/usr/share".into());
    let mut dirs: Vec<PathBuf> = home.into_iter().collect();
    for dir in env::split_paths(&system).filter(|dir| dir.is_absolute()) {
        if !dirs.contains(&dir) {
            dirs.push(dir);
        }
    }
    dirs
}

/// `<data dir>/applications` for each data directory.
#[must_use]
pub fn application_dirs(data_dirs: &[PathBuf]) -> Vec<PathBuf> {
    data_dirs
        .iter()
        .map(|dir| dir.join("applications"))
        .collect()
}

/// Environment the visibility rules depend on.
pub struct ScanContext {
    pub locale: Locale,
    /// `XDG_CURRENT_DESKTOP`, split on `:`.
    pub desktops: Vec<String>,
    pub path: Vec<PathBuf>,
}

impl ScanContext {
    #[must_use]
    pub fn from_env() -> Self {
        Self {
            locale: Locale::from_env(),
            desktops: env::var("XDG_CURRENT_DESKTOP")
                .unwrap_or_default()
                .split(':')
                .filter(|desktop| !desktop.is_empty())
                .map(str::to_owned)
                .collect(),
            path: env::var_os("PATH")
                .map(|path| env::split_paths(&path).collect())
                .unwrap_or_default(),
        }
    }

    fn program_exists(&self, program: &str) -> bool {
        use std::os::unix::fs::PermissionsExt;
        let executable = |path: &Path| {
            std::fs::metadata(path)
                .is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
        };
        if program.contains('/') {
            return executable(Path::new(program));
        }
        self.path.iter().any(|dir| executable(&dir.join(program)))
    }
}

/// Visible applications from `dirs` (highest priority first). Each desktop
/// file ID is taken from the first directory that has it, so a user's copy
/// with `Hidden=true` hides the system entry.
#[must_use]
pub fn scan(dirs: &[PathBuf], cx: &ScanContext) -> Vec<DesktopEntry> {
    let mut seen = HashSet::new();
    let mut apps = Vec::new();
    for dir in dirs {
        let mut files = Vec::new();
        collect(dir, dir, &mut files);
        files.sort();
        for (id, path) in files {
            if !seen.insert(id.clone()) {
                continue;
            }
            let Ok(text) = std::fs::read_to_string(&path) else {
                debug!(path = %path.display(), "unreadable desktop entry");
                continue;
            };
            let Some(entry) = DesktopEntry::parse(&id, &path, &text, &cx.locale) else {
                continue;
            };
            if entry.is_visible(&cx.desktops, |program| cx.program_exists(program)) {
                apps.push(entry);
            }
        }
    }
    apps
}

/// Recursively finds `.desktop` files; subdirectories join the ID with `-`.
fn collect(root: &Path, dir: &Path, out: &mut Vec<(String, PathBuf)>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for path in entries.filter_map(Result::ok).map(|entry| entry.path()) {
        if path.is_dir() {
            collect(root, &path, out);
        } else if path.extension().is_some_and(|ext| ext == "desktop")
            && let Ok(relative) = path.strip_prefix(root)
        {
            let id = relative
                .components()
                .map(|part| part.as_os_str().to_string_lossy())
                .collect::<Vec<_>>()
                .join("-");
            out.push((id, path));
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use super::{ScanContext, scan};
    use crate::desktop::Locale;

    fn write(path: &Path, body: &str) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(
            path,
            format!("[Desktop Entry]\nType=Application\nExec=x\n{body}"),
        )
        .unwrap();
    }

    #[test]
    fn earlier_dirs_shadow_later_ones_and_subdirs_form_ids() {
        let root = tempfile::tempdir().unwrap();
        let user = root.path().join("user");
        let system = root.path().join("system");
        write(&user.join("hidden.desktop"), "Name=User\nHidden=true");
        write(&system.join("hidden.desktop"), "Name=System");
        write(&user.join("both.desktop"), "Name=User Copy");
        write(&system.join("both.desktop"), "Name=System Copy");
        write(&system.join("kde/konsole.desktop"), "Name=Konsole");
        write(&system.join("nodisplay.desktop"), "Name=N\nNoDisplay=true");
        std::fs::write(system.join("readme.txt"), "x").unwrap();

        let cx = ScanContext {
            locale: Locale::default(),
            desktops: vec!["GNOME".to_owned()],
            path: Vec::<PathBuf>::new(),
        };
        let apps = scan(&[user, system], &cx);
        let ids: Vec<(&str, &str)> = apps
            .iter()
            .map(|app| (app.id.as_str(), app.name.as_str()))
            .collect();
        assert_eq!(
            ids,
            [
                ("both.desktop", "User Copy"),
                ("kde-konsole.desktop", "Konsole")
            ]
        );
    }
}
