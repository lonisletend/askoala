use std::{fs, io::ErrorKind, path::Path};

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::AppPaths;

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AppConfig {
    pub window: WindowConfig,
    pub appearance: AppearanceConfig,
}

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AppearanceConfig {
    pub mode: AppearanceMode,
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

    fn write(&self, path: &Path) -> Result<(), ConfigError> {
        let contents = toml::to_string_pretty(self)?;
        fs::write(path, contents).map_err(|source| ConfigError::Write {
            path: path.display().to_string(),
            source,
        })
    }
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
