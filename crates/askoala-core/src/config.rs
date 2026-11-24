use std::{fs, io::ErrorKind, path::Path};

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::AppPaths;

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AppConfig {
    pub window: WindowConfig,
    pub appearance: AppearanceConfig,
    pub clipboard: ClipboardConfig,
    pub plugins: PluginsConfig,
}

/// External plugin isolation and limits, see `docs/design.md` section 11.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PluginsConfig {
    /// Run plugins without bubblewrap when it is unusable. Off by default:
    /// an unsandboxed plugin can read the whole home directory.
    pub allow_unsandboxed: bool,
    /// systemd `MemoryMax` per plugin, e.g. `512M`; empty for no limit.
    pub memory_max: String,
    /// systemd `TasksMax` per plugin; 0 for no limit.
    pub tasks_max: u32,
}

impl Default for PluginsConfig {
    fn default() -> Self {
        Self {
            allow_unsandboxed: false,
            memory_max: "512M".to_owned(),
            tasks_max: 64,
        }
    }
}

/// Clipboard history (`clip-stack`), see `docs/design.md` section 8.2.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ClipboardConfig {
    /// Record copies reported by the GNOME extension.
    pub record: bool,
    pub max_items: usize,
    pub retention_days: u32,
    /// Larger copies are not recorded.
    pub max_item_bytes: usize,
    /// Skip copies a password manager marks as secret.
    pub skip_secrets: bool,
    /// Desktop ids whose copies are never recorded, e.g.
    /// `org.keepassxc.KeePassXC`.
    pub exclude_apps: Vec<String>,
}

impl Default for ClipboardConfig {
    fn default() -> Self {
        Self {
            record: true,
            max_items: 1000,
            retention_days: 30,
            max_item_bytes: 256 * 1024,
            skip_secrets: true,
            exclude_apps: Vec::new(),
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AppearanceConfig {
    pub mode: AppearanceMode,
    /// `system` (follow GNOME's dark style), `light`, `dark` or the name
    /// of a file in `$XDG_CONFIG_HOME/askoala/themes/`.
    pub theme: String,
}

impl Default for AppearanceConfig {
    fn default() -> Self {
        Self {
            mode: AppearanceMode::default(),
            theme: "system".to_owned(),
        }
    }
}

/// Window background treatment, see `docs/design.md` section 5.2.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AppearanceMode {
    /// Real background blur when the GNOME extension supports it.
    #[default]
    Auto,
    /// Require real blur and report a diagnostic when it is unavailable.
    Blur,
    /// GPUI alpha composition only.
    Translucent,
}

impl AppearanceMode {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Blur => "blur",
            Self::Translucent => "translucent",
        }
    }

    #[must_use]
    pub const fn wants_blur(self) -> bool {
        !matches!(self, Self::Translucent)
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct WindowConfig {
    pub hide_on_focus_loss: bool,
    /// After Escape or focus loss, the next show restores the input if it
    /// opens within this many seconds; 0 always starts empty. Running an
    /// action always clears the input.
    pub restore_query_seconds: u64,
}

impl Default for WindowConfig {
    fn default() -> Self {
        Self {
            hide_on_focus_loss: true,
            restore_query_seconds: 90,
        }
    }
}

#[derive(Debug, Error)]
pub enum ConfigError {
    #[error("failed to read config {path}: {source}")]
    Read {
        path: String,
        source: std::io::Error,
    },
    #[error("failed to parse config {path}: {source}")]
    Parse {
        path: String,
        source: toml::de::Error,
    },
    #[error("failed to serialize default config: {0}")]
    Serialize(#[from] toml::ser::Error),
    #[error("failed to write config {path}: {source}")]
    Write {
        path: String,
        source: std::io::Error,
    },
}

impl AppConfig {
    /// Loads the user configuration, creating a default file when absent.
    ///
    /// # Errors
    ///
    /// Returns an error when the file cannot be read, parsed, serialized, or written.
    pub fn load_or_create(paths: &AppPaths) -> Result<Self, ConfigError> {
        let path = paths.config_file();
        match fs::read_to_string(&path) {
            Ok(contents) => toml::from_str(&contents).map_err(|source| ConfigError::Parse {
                path: path.display().to_string(),
                source,
            }),
            Err(error) if error.kind() == ErrorKind::NotFound => {
                let config = Self::default();
                config.write(&path)?;
                Ok(config)
            }
            Err(source) => Err(ConfigError::Read {
                path: path.display().to_string(),
                source,
            }),
        }
    }

    /// Like [`Self::load_or_create`], but a broken file falls back to the
    /// defaults so the launcher keeps working; the error is returned for
    /// reporting. The file is never overwritten.
    #[must_use]
    pub fn load_or_default(paths: &AppPaths) -> (Self, Option<ConfigError>) {
        match Self::load_or_create(paths) {
            Ok(config) => (config, None),
            Err(error) => (Self::default(), Some(error)),
        }
    }

    /// Sets `[appearance] theme` in the config file, keeping everything else
    /// (comments and unknown keys included) as written.
    ///
    /// # Errors
    ///
    /// Fails when the file cannot be read or written.
    pub fn set_theme(paths: &AppPaths, theme: &str) -> Result<(), ConfigError> {
        let path = paths.config_file();
        let text = match fs::read_to_string(&path) {
            Ok(text) => text,
            Err(error) if error.kind() == ErrorKind::NotFound => String::new(),
            Err(source) => {
                return Err(ConfigError::Read {
                    path: path.display().to_string(),
                    source,
                });
            }
        };
        let updated = with_theme(&text, theme);
        fs::write(&path, updated).map_err(|source| ConfigError::Write {
            path: path.display().to_string(),
            source,
        })
    }

    fn write(&self, path: &Path) -> Result<(), ConfigError> {
        let contents = toml::to_string_pretty(self)?;
        fs::write(path, contents).map_err(|source| ConfigError::Write {
            path: path.display().to_string(),
            source,
        })
    }
}

/// Replaces or inserts `theme = "<name>"` in the `[appearance]` table.
fn with_theme(text: &str, theme: &str) -> String {
    let line = format!("theme = {}", toml::Value::String(theme.to_owned()));
    let mut lines: Vec<String> = text.lines().map(str::to_owned).collect();
    let header = lines.iter().position(|line| line.trim() == "[appearance]");
    if let Some(start) = header {
        let end = lines[start + 1..]
            .iter()
            .position(|line| line.trim_start().starts_with('['))
            .map_or(lines.len(), |offset| start + 1 + offset);
        let existing = (start + 1..end).find(|&index| {
            let trimmed = lines[index].trim_start();
            trimmed
                .strip_prefix("theme")
                .is_some_and(|rest| rest.trim_start().starts_with('='))
        });
        match existing {
            Some(index) => lines[index] = line,
            None => lines.insert(start + 1, line),
        }
    } else {
        if lines.last().is_some_and(|last| !last.is_empty()) {
            lines.push(String::new());
        }
        lines.push("[appearance]".to_owned());
        lines.push(line);
    }
    let mut out = lines.join("\n");
    out.push('\n');
    out
}

#[cfg(test)]
mod tests {
    use tempfile::TempDir;

    use super::*;

    #[test]
    fn creates_and_reloads_default_config() {
        let root = TempDir::new().unwrap();
        let paths = AppPaths::for_test(root.path()).unwrap();

        let created = AppConfig::load_or_create(&paths).unwrap();
        let loaded = AppConfig::load_or_create(&paths).unwrap();

        assert_eq!(created, AppConfig::default());
        assert_eq!(loaded, created);
        assert!(paths.config_file().is_file());
    }

    #[test]
    fn clipboard_defaults_fill_partial_sections() {
        let config: AppConfig =
            toml::from_str("[clipboard]\nexclude_apps = [\"org.keepassxc.KeePassXC\"]\n").unwrap();
        assert_eq!(config.clipboard.max_items, 1000);
        assert_eq!(config.clipboard.retention_days, 30);
        assert!(config.clipboard.skip_secrets);
        assert_eq!(config.clipboard.exclude_apps, ["org.keepassxc.KeePassXC"]);
    }

    #[test]
    fn broken_file_falls_back_to_defaults_without_overwriting() {
        let root = TempDir::new().unwrap();
        let paths = AppPaths::for_test(root.path()).unwrap();
        std::fs::write(paths.config_file(), "[appearance]\nmode = auto\n").unwrap();
        let (config, error) = AppConfig::load_or_default(&paths);
        assert_eq!(config, AppConfig::default());
        assert!(matches!(error, Some(ConfigError::Parse { .. })));
        assert_eq!(
            std::fs::read_to_string(paths.config_file()).unwrap(),
            "[appearance]\nmode = auto\n"
        );
    }

    #[test]
    fn setting_the_theme_keeps_the_rest_of_the_file() {
        let original =
            "# mine\n[window]\nhide_on_focus_loss = false\n\n[appearance]\nmode = \"auto\"\n";
        let updated = with_theme(original, "light");
        assert_eq!(
            updated,
            "# mine\n[window]\nhide_on_focus_loss = false\n\n[appearance]\ntheme = \"light\"\nmode = \"auto\"\n"
        );
        let again = with_theme(&updated, "my \"theme\"");
        let config: AppConfig = toml::from_str(&again).unwrap();
        assert_eq!(config.appearance.theme, "my \"theme\"");
        assert!(!config.window.hide_on_focus_loss);
        let fresh = with_theme("[window]\nrestore_query_seconds = 5", "dark");
        assert!(
            toml::from_str::<AppConfig>(&fresh)
                .unwrap()
                .appearance
                .theme
                == "dark"
        );
        assert_eq!(with_theme("", "dark"), "[appearance]\ntheme = \"dark\"\n");
    }

    #[test]
    fn retired_keys_are_ignored() {
        let config: AppConfig = toml::from_str("[window]\nclear_query_on_hide = true\n").unwrap();
        assert_eq!(config.window, WindowConfig::default());
    }

    #[test]
    fn appearance_defaults_to_auto_for_existing_files() {
        let config: AppConfig = toml::from_str("[window]\nhide_on_focus_loss = false\n").unwrap();
        assert_eq!(config.appearance.mode, AppearanceMode::Auto);
        let config: AppConfig = toml::from_str("[appearance]\nmode = \"translucent\"\n").unwrap();
        assert!(!config.appearance.mode.wants_blur());
        assert!(toml::from_str::<AppConfig>("[appearance]\nmode = \"frosted\"\n").is_err());
    }
}
