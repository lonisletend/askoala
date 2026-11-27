//! Freedesktop Icon Theme lookup
//! (<https://specifications.freedesktop.org/icon-theme-spec/latest/>), reduced
//! to what a launcher needs: one good file per icon name, cached.

use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    process::Command,
    sync::Mutex,
};

const TARGET_SIZE: u32 = 48;
const EXTENSIONS: [&str; 3] = ["svg", "png", "xpm"];

pub struct IconResolver {
    /// Theme directories in lookup order: chosen theme, its parents, hicolor.
    themes: Vec<Vec<PathBuf>>,
    pixmaps: Vec<PathBuf>,
    cache: Mutex<HashMap<String, Option<PathBuf>>>,
}

impl IconResolver {
    /// Resolves themes from the GNOME setting and the XDG data directories.
    #[must_use]
    pub fn from_env(data_dirs: &[PathBuf]) -> Self {
        let theme = Command::new("gsettings")
            .args(["get", "org.gnome.desktop.interface", "icon-theme"])
            .output()
            .ok()
            .filter(|output| output.status.success())
            .map(|output| {
                String::from_utf8_lossy(&output.stdout)
                    .trim()
                    .trim_matches('\'')
                    .to_owned()
            })
            .filter(|theme| !theme.is_empty())
            .unwrap_or_else(|| "Adwaita".to_owned());
        let mut bases: Vec<PathBuf> = std::env::var_os("HOME")
            .map(|home| vec![PathBuf::from(home).join(".icons")])
            .unwrap_or_default();
        bases.extend(data_dirs.iter().map(|dir| dir.join("icons")));
        let pixmaps = data_dirs.iter().map(|dir| dir.join("pixmaps")).collect();
        Self::new(&theme, &bases, pixmaps)
    }

    /// `bases` are icon base directories (`~/.icons`, `<data>/icons`).
    #[must_use]
    pub fn new(theme: &str, bases: &[PathBuf], pixmaps: Vec<PathBuf>) -> Self {
        let mut order = Vec::new();
        let mut seen = HashSet::new();
        let mut queue = vec![theme.to_owned()];
        while let Some(name) = queue.pop() {
            if !seen.insert(name.clone()) {
                continue;
            }
            let dirs: Vec<PathBuf> = bases
                .iter()
                .map(|base| base.join(&name))
                .filter(|dir| dir.is_dir())
                .collect();
            let parents = dirs
                .iter()
                .find_map(|dir| std::fs::read_to_string(dir.join("index.theme")).ok())
                .map(|index| theme_inherits(&index))
                .unwrap_or_default();
            if !dirs.is_empty() {
                order.push(dirs);
            }
            // Depth-first in declared order: push reversed onto the stack.
            queue.extend(parents.into_iter().rev());
        }
        if !seen.contains("hicolor") {
            let hicolor: Vec<PathBuf> = bases
                .iter()
                .map(|base| base.join("hicolor"))
                .filter(|dir| dir.is_dir())
                .collect();
            if !hicolor.is_empty() {
                order.push(hicolor);
            }
        }
        Self {
            themes: order,
            pixmaps,
            cache: Mutex::default(),
        }
    }

    /// Absolute paths are used as-is; names are looked up and cached.
    #[must_use]
    pub fn resolve(&self, icon: &str) -> Option<PathBuf> {
        let path = Path::new(icon);
        if path.is_absolute() {
            return path.is_file().then(|| path.to_owned());
        }
        if let Some(cached) = self
            .cache
            .lock()
            .ok()
            .and_then(|cache| cache.get(icon).cloned())
        {
            return cached;
        }
        let found = self.lookup(icon);
        if let Ok(mut cache) = self.cache.lock() {
            cache.insert(icon.to_owned(), found.clone());
        }
        found
    }

    fn lookup(&self, name: &str) -> Option<PathBuf> {
        // Icon names may carry an extension by mistake ("foo.png").
        let name = EXTENSIONS
            .iter()
            .find_map(|ext| name.strip_suffix(&format!(".{ext}")))
            .unwrap_or(name);
        for dirs in &self.themes {
            if let Some(found) = dirs
                .iter()
                .filter_map(|dir| best_in_theme(dir, name))
                .min_by_key(|(score, _)| *score)
            {
                return Some(found.1);
            }
        }
        self.pixmaps.iter().find_map(|dir| {
            EXTENSIONS
                .iter()
                .map(|ext| dir.join(format!("{name}.{ext}")))
                .find(|path| path.is_file())
        })
    }
}

fn theme_inherits(index: &str) -> Vec<String> {
    index
        .lines()
        .find_map(|line| line.trim().strip_prefix("Inherits="))
        .map(|value| {
            value
                .split(',')
                .map(|theme| theme.trim().to_owned())
                .filter(|theme| !theme.is_empty())
                .collect()
        })
        .unwrap_or_default()
}

/// Best file for `name` in one theme directory; lower score is better.
/// Prefers scalable icons, then the size closest to 48 px, larger first.
/// Themes use either `<size>/<category>/` or `<category>/<size>/`.
fn best_in_theme(theme_dir: &Path, name: &str) -> Option<(u32, PathBuf)> {
    let mut best: Option<(u32, PathBuf)> = None;
    for outer in subdirs(theme_dir) {
        let outer_score = dir_score(&outer);
        for inner in subdirs(&outer) {
            // In <size>/<category>/ the outer name scores; in <category>/<size>/
            // the inner one does. Category names score u32::MAX.
            let score = outer_score.min(dir_score(&inner));
            if score == u32::MAX || best.as_ref().is_some_and(|(current, _)| *current <= score) {
                continue;
            }
            if let Some(path) = EXTENSIONS
                .iter()
                .map(|ext| inner.join(format!("{name}.{ext}")))
                .find(|path| path.is_file())
            {
                best = Some((score, path));
            }
        }
    }
    best
}

fn subdirs(dir: &Path) -> impl Iterator<Item = PathBuf> {
    std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| path.is_dir())
}

fn dir_score(dir: &Path) -> u32 {
    dir.file_name()
        .and_then(|name| name.to_str())
        .map_or(u32::MAX, size_score)
}

fn size_score(dir_name: &str) -> u32 {
    match dir_name {
        "scalable" => return 0,
        "symbolic" => return 2000,
        _ => {}
    }
    match parse_effective_size(dir_name) {
        // Downscaling looks fine: any icon at least 48 px beats a smaller one.
        Some(size) if size >= TARGET_SIZE => 1 + (size - TARGET_SIZE).min(998),
        // Upscaled small icons look blurry; rank them after larger ones.
        Some(size) => 1000 + (TARGET_SIZE - size),
        None => u32::MAX,
    }
}

/// Parses directory names such as `48x48`, `64`, `24x24@2`, or `32@2x` into
/// their effective pixel size (`base * scale`).
fn parse_effective_size(dir_name: &str) -> Option<u32> {
    let (base, scale_part) = dir_name
        .split_once('@')
        .map_or((dir_name, None), |(base, scale)| (base, Some(scale)));
    let size: u32 = base.split('x').next()?.parse().ok()?;
    let scale: u32 = scale_part
        .and_then(|scale| scale.trim_end_matches('x').parse().ok())
        .unwrap_or(1);
    size.checked_mul(scale)
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::IconResolver;

    fn touch(path: &Path) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, "").unwrap();
    }

    #[test]
    fn prefers_theme_then_parent_then_hicolor_and_scalable_or_close_sizes() {
        let root = tempfile::tempdir().unwrap();
        let base = root.path().join("icons");
        std::fs::create_dir_all(base.join("Custom")).unwrap();
        std::fs::write(
            base.join("Custom/index.theme"),
            "[Icon Theme]\nInherits=Parent\n",
        )
        .unwrap();
        touch(&base.join("Custom/16x16/apps/small.png"));
        touch(&base.join("Custom/256x256/apps/small.png"));
        touch(&base.join("Custom/24x24@2/apps/hidpi.png"));
        touch(&base.join("Custom/32x32/apps/hidpi.png"));
        touch(&base.join("Parent/scalable/apps/inherited.svg"));
        touch(&base.join("hicolor/48x48/apps/app.png"));
        touch(&base.join("hicolor/scalable/apps/app.svg"));
        touch(&base.join("Parent/apps/64/nested.svg"));
        touch(&root.path().join("pixmaps/legacy.xpm"));

        let resolver = IconResolver::new(
            "Custom",
            std::slice::from_ref(&base),
            vec![root.path().join("pixmaps")],
        );
        let name = |icon: &str| {
            resolver
                .resolve(icon)
                .map(|path| path.strip_prefix(root.path()).unwrap().to_owned())
        };
        assert_eq!(
            name("small").unwrap(),
            Path::new("icons/Custom/256x256/apps/small.png")
        );
        assert_eq!(
            name("hidpi").unwrap(),
            Path::new("icons/Custom/24x24@2/apps/hidpi.png")
        );
        assert_eq!(
            name("inherited").unwrap(),
            Path::new("icons/Parent/scalable/apps/inherited.svg")
        );
        assert_eq!(
            name("app").unwrap(),
            Path::new("icons/hicolor/scalable/apps/app.svg")
        );
        assert_eq!(
            name("nested").unwrap(),
            Path::new("icons/Parent/apps/64/nested.svg")
        );
        assert_eq!(name("legacy.xpm").unwrap(), Path::new("pixmaps/legacy.xpm"));
        assert!(resolver.resolve("missing").is_none());
    }
}
