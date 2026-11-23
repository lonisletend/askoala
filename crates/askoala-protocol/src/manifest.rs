//! `plugin.toml` manifest v1 (`docs/design.md` section 6.2).

use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::message::PROTOCOL_VERSION;

pub const MANIFEST_FILE: &str = "plugin.toml";
pub const MANIFEST_VERSION: u32 = 1;

/// Capabilities a plugin may request through `host/call`.
pub mod capability {
    /// Plugin-private JSON key-value store.
    pub const STORAGE: &str = "storage";
    /// Network access from inside the sandbox; not a host call.
    pub const NETWORK: &str = "network";

    pub const ALL: &[&str] = &[STORAGE, NETWORK];
}

/// How a command treats the text after its alias.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ArgumentMode {
    /// The command ignores the input text.
    None,
    /// Input filters or parameterizes the command; empty is fine.
    #[default]
    Optional,
    /// Nothing is queried until the user types an argument.
    Required,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    pub manifest_version: u32,
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub description: String,
    pub version: String,
    pub protocol: u32,
    /// Executable, relative to the plugin directory.
    pub entrypoint: PathBuf,
    #[serde(default)]
    pub argument_mode: ArgumentMode,
    #[serde(default)]
    pub aliases: Vec<String>,
    /// One or two characters shown as the command icon.
    #[serde(default)]
    pub icon: Option<String>,
    #[serde(default)]
    pub capabilities: Vec<String>,
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum ManifestError {
    #[error("cannot read manifest: {0}")]
    Read(String),
    #[error("invalid manifest: {0}")]
    Parse(String),
    #[error("unsupported manifest_version {0}, expected {MANIFEST_VERSION}")]
    ManifestVersion(u32),
    #[error("unsupported protocol {0}, this Askoala speaks protocol {PROTOCOL_VERSION}")]
    Protocol(u32),
    #[error("invalid {field} {value:?}: use lowercase letters, digits and '-'")]
    Identifier { field: &'static str, value: String },
    #[error("entrypoint {0:?} must be a relative path inside the plugin directory")]
    Entrypoint(PathBuf),
    #[error("unknown capability {0:?}")]
    Capability(String),
    #[error("name must not be empty")]
    EmptyName,
}

impl Manifest {
    /// Parses and validates manifest text.
    ///
    /// # Errors
    ///
    /// Returns the first problem found; see [`ManifestError`].
    pub fn parse(text: &str) -> Result<Self, ManifestError> {
        let manifest: Self = toml::from_str(text)
            .map_err(|error| ManifestError::Parse(error.message().to_owned()))?;
        manifest.validate()?;
        Ok(manifest)
    }

    /// Loads `plugin.toml` from `dir`.
    ///
    /// # Errors
    ///
    /// Fails when the file cannot be read or is invalid.
    pub fn load(dir: &Path) -> Result<Self, ManifestError> {
        let text = std::fs::read_to_string(dir.join(MANIFEST_FILE))
            .map_err(|error| ManifestError::Read(error.to_string()))?;
        Self::parse(&text)
    }

    fn validate(&self) -> Result<(), ManifestError> {
        if self.manifest_version != MANIFEST_VERSION {
            return Err(ManifestError::ManifestVersion(self.manifest_version));
        }
        if self.protocol != PROTOCOL_VERSION {
            return Err(ManifestError::Protocol(self.protocol));
        }
        identifier("id", &self.id)?;
        for alias in &self.aliases {
            identifier("alias", alias)?;
        }
        if self.name.trim().is_empty() {
            return Err(ManifestError::EmptyName);
        }
        let inside = self.entrypoint.components().count() > 0
            && self
                .entrypoint
                .components()
                .all(|component| matches!(component, Component::Normal(_)));
        if !inside {
            return Err(ManifestError::Entrypoint(self.entrypoint.clone()));
        }
        if let Some(unknown) = self
            .capabilities
            .iter()
            .find(|capability| !capability::ALL.contains(&capability.as_str()))
        {
            return Err(ManifestError::Capability(unknown.clone()));
        }
        Ok(())
    }
}

fn identifier(field: &'static str, value: &str) -> Result<(), ManifestError> {
    let valid = !value.is_empty()
        && value.len() <= 64
        && !value.starts_with('-')
        && value
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-');
    if valid {
        Ok(())
    } else {
        Err(ManifestError::Identifier {
            field,
            value: value.to_owned(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::{ArgumentMode, Manifest, ManifestError};

    const VALID: &str = r#"
manifest_version = 1
id = "hello"
name = "Hello"
version = "0.1.0"
protocol = 1
entrypoint = "bin/askoala-hello"
argument_mode = "required"
aliases = ["hi"]
capabilities = ["storage"]
"#;

    fn with(replace: &str, by: &str) -> Result<Manifest, ManifestError> {
        Manifest::parse(&VALID.replace(replace, by))
    }

    #[test]
    fn parses_a_valid_manifest() {
        let manifest = Manifest::parse(VALID).unwrap();
        assert_eq!(manifest.argument_mode, ArgumentMode::Required);
        assert_eq!(manifest.capabilities, ["storage"]);
    }

    #[test]
    fn rejects_invalid_fields() {
        assert_eq!(
            with("protocol = 1", "protocol = 2"),
            Err(ManifestError::Protocol(2))
        );
        assert!(matches!(
            with(r#"id = "hello""#, r#"id = "Hello""#),
            Err(ManifestError::Identifier { .. })
        ));
        assert!(matches!(
            with(r#"["hi"]"#, r#"["hi there"]"#),
            Err(ManifestError::Identifier { .. })
        ));
        for entry in ["../evil", "/usr/bin/sh", "bin/../../x", ""] {
            assert!(
                matches!(
                    with(r#""bin/askoala-hello""#, &format!("{entry:?}")),
                    Err(ManifestError::Entrypoint(_))
                ),
                "{entry}"
            );
        }
        assert_eq!(
            with(r#"["storage"]"#, r#"["filesystem"]"#),
            Err(ManifestError::Capability("filesystem".to_owned()))
        );
        assert!(matches!(
            with("protocol = 1", "protocol = 1\nextra = 1"),
            Err(ManifestError::Parse(_))
        ));
    }
}
