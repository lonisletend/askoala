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
    /// Use the host's configured AI provider profiles without seeing API keys.
    pub const AI: &str = "ai";
    /// Read the active selection/clipboard and paste into the previous window.
    pub const CLIPBOARD: &str = "clipboard";

    pub const ALL: &[&str] = &[STORAGE, NETWORK, AI, CLIPBOARD];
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
    /// One or two characters; the default icon of every command.
    #[serde(default)]
    pub icon: Option<String>,
    /// What the plugin offers in the launcher, declared as `[[commands]]`.
    /// The host registers each as `<plugin id>.<command id>`.
    pub commands: Vec<CommandSpec>,
    #[serde(default)]
    pub capabilities: Vec<String>,
    /// Per-plugin settings the host renders and stores.
    #[serde(default)]
    pub settings: Vec<SettingSpec>,
}

/// One command of a plugin, declared as `[[commands]]`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CommandSpec {
    /// Unique within the plugin; lowercase letters, digits and '-'.
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub description: String,
    /// Typed in the root search before an argument, e.g. `tr hello`.
    #[serde(default)]
    pub aliases: Vec<String>,
    #[serde(default)]
    pub argument_mode: ArgumentMode,
    /// Overrides the plugin icon.
    #[serde(default)]
    pub icon: Option<String>,
}

pub const MAX_COMMANDS: usize = 16;

/// One plugin setting, declared as `[[settings]]` in `plugin.toml`.
/// Unknown keys are ignored here: serde cannot reject them on a struct
/// with a flattened enum.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct SettingSpec {
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub description: String,
    /// The plugin is not queried until required settings have values.
    #[serde(default)]
    pub required: bool,
    #[serde(flatten)]
    pub kind: SettingKind,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum SettingKind {
    Text {
        #[serde(default)]
        default: String,
        #[serde(default)]
        placeholder: String,
    },
    /// Kept in the system keyring; never shown, logged or exported.
    Secret {
        #[serde(default)]
        placeholder: String,
    },
    Number {
        #[serde(default)]
        default: Option<i64>,
        #[serde(default)]
        min: Option<i64>,
        #[serde(default)]
        max: Option<i64>,
    },
    Checkbox {
        #[serde(default)]
        default: bool,
    },
    Select {
        options: Vec<SettingOption>,
        #[serde(default)]
        default: String,
    },
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SettingOption {
    pub value: String,
    pub title: String,
}

pub const MAX_SETTINGS: usize = 32;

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
    #[error("command {id:?}: {problem}")]
    Command { id: String, problem: String },
    #[error("setting {id:?}: {problem}")]
    Setting { id: String, problem: String },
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
        if self.name.trim().is_empty() {
            return Err(ManifestError::EmptyName);
        }
        self.validate_commands()?;
        let inside = self.entrypoint.components().count() > 0
            && self
                .entrypoint
                .components()
                .all(|component| matches!(component, Component::Normal(_)));
        if !inside {
            return Err(ManifestError::Entrypoint(self.entrypoint.clone()));
        }
        self.validate_settings()?;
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

impl Manifest {
    /// The id the host registers `command` under.
    #[must_use]
    pub fn command_id(&self, command: &CommandSpec) -> String {
        format!("{}.{}", self.id, command.id)
    }

    fn validate_commands(&self) -> Result<(), ManifestError> {
        let problem = |id: &str, problem: &str| ManifestError::Command {
            id: id.to_owned(),
            problem: problem.to_owned(),
        };
        if self.commands.is_empty() || self.commands.len() > MAX_COMMANDS {
            return Err(problem(
                "",
                &format!("declare 1–{MAX_COMMANDS} [[commands]]"),
            ));
        }
        let mut ids = std::collections::HashSet::new();
        let mut aliases = std::collections::HashSet::new();
        for command in &self.commands {
            identifier("command id", &command.id)?;
            if !ids.insert(&command.id) {
                return Err(problem(&command.id, "declared twice"));
            }
            if command.name.trim().is_empty() {
                return Err(problem(&command.id, "name must not be empty"));
            }
            for alias in &command.aliases {
                identifier("alias", alias)?;
                if !aliases.insert(alias) {
                    return Err(problem(
                        &command.id,
                        &format!("alias {alias:?} is used twice"),
                    ));
                }
            }
        }
        Ok(())
    }

    fn validate_settings(&self) -> Result<(), ManifestError> {
        let problem = |id: &str, problem: &str| ManifestError::Setting {
            id: id.to_owned(),
            problem: problem.to_owned(),
        };
        if self.settings.len() > MAX_SETTINGS {
            return Err(problem("", &format!("at most {MAX_SETTINGS} settings")));
        }
        let mut seen = std::collections::HashSet::new();
        for setting in &self.settings {
            let valid_id = !setting.id.is_empty()
                && setting.id.len() <= 64
                && setting
                    .id
                    .bytes()
                    .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_');
            if !valid_id {
                return Err(problem(
                    &setting.id,
                    "use lowercase letters, digits and '_'",
                ));
            }
            if !seen.insert(&setting.id) {
                return Err(problem(&setting.id, "declared twice"));
            }
            if setting.title.trim().is_empty() {
                return Err(problem(&setting.id, "title must not be empty"));
            }
            match &setting.kind {
                SettingKind::Number { default, min, max } => {
                    if let (Some(min), Some(max)) = (min, max)
                        && min > max
                    {
                        return Err(problem(&setting.id, "min is greater than max"));
                    }
                    if let Some(default) = default
                        && (min.is_some_and(|min| *default < min)
                            || max.is_some_and(|max| *default > max))
                    {
                        return Err(problem(&setting.id, "default is outside min–max"));
                    }
                }
                SettingKind::Select { options, default } => {
                    if options.is_empty() || options.len() > 256 {
                        return Err(problem(&setting.id, "needs 1–256 options"));
                    }
                    if !default.is_empty() && !options.iter().any(|option| option.value == *default)
                    {
                        return Err(problem(&setting.id, "default is not one of the options"));
                    }
                }
                SettingKind::Text { .. }
                | SettingKind::Secret { .. }
                | SettingKind::Checkbox { .. } => {}
            }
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
    use super::{ArgumentMode, Manifest, ManifestError, SettingKind};

    const VALID: &str = r#"
manifest_version = 1
id = "hello"
name = "Hello"
version = "0.1.0"
protocol = 1
entrypoint = "bin/askoala-hello"
capabilities = ["storage"]

[[commands]]
id = "greet"
name = "Greet"
argument_mode = "required"
aliases = ["hi"]

[[commands]]
id = "count"
name = "Count"
"#;

    fn with(replace: &str, by: &str) -> Result<Manifest, ManifestError> {
        Manifest::parse(&VALID.replace(replace, by))
    }

    #[test]
    fn parses_a_valid_manifest() {
        let manifest = Manifest::parse(VALID).unwrap();
        assert_eq!(manifest.commands[0].argument_mode, ArgumentMode::Required);
        assert_eq!(manifest.commands[1].argument_mode, ArgumentMode::Optional);
        assert_eq!(manifest.command_id(&manifest.commands[1]), "hello.count");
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
        for (from, to) in [
            (r#"id = "count""#, r#"id = "greet""#),
            (r#"name = "Count""#, r#"name = "Count"\naliases = ["hi"]"#),
            (r#"name = "Count""#, r#"name = " ""#),
            (r#"id = "count""#, r#"id = "Count""#),
        ] {
            assert!(with(from, to).is_err(), "{to}");
        }
        let none = VALID[..VALID.find("[[commands]]").unwrap()].to_owned();
        assert!(matches!(
            Manifest::parse(&none),
            Err(ManifestError::Parse(_))
        ));
        let empty = format!("{none}commands = []\n");
        assert!(matches!(
            Manifest::parse(&empty),
            Err(ManifestError::Command { .. })
        ));
    }

    #[test]
    fn parses_and_checks_settings() {
        let base = "manifest_version = 1\nid = \"llm\"\nname = \"LLM\"\nversion = \"1\"\nprotocol = 1\nentrypoint = \"bin/llm\"\n[[commands]]\nid = \"ask\"\nname = \"Ask\"\n";
        let manifest = Manifest::parse(&format!(
            "{base}[[settings]]\nid = \"gateway_url\"\ntitle = \"Gateway\"\ntype = \"text\"\ndefault = \"https://x\"\nrequired = true\n\
             [[settings]]\nid = \"api_key\"\ntitle = \"API Key\"\ntype = \"secret\"\n\
             [[settings]]\nid = \"model\"\ntitle = \"Model\"\ntype = \"select\"\noptions = [{{ value = \"a\", title = \"A\" }}]\ndefault = \"a\"\n\
             [[settings]]\nid = \"max_tokens\"\ntitle = \"Max tokens\"\ntype = \"number\"\nmin = 1\nmax = 8192\ndefault = 1024\n"
        ))
        .unwrap();
        assert_eq!(manifest.settings.len(), 4);
        assert!(matches!(
            manifest.settings[1].kind,
            SettingKind::Secret { .. }
        ));
        for bad in [
            "[[settings]]\nid = \"Bad\"\ntitle = \"x\"\ntype = \"text\"\n",
            "[[settings]]\nid = \"a\"\ntitle = \"x\"\ntype = \"color\"\n",
            "[[settings]]\nid = \"a\"\ntitle = \"x\"\ntype = \"number\"\nmin = 5\nmax = 1\n",
            "[[settings]]\nid = \"a\"\ntitle = \"x\"\ntype = \"select\"\noptions = []\n",
            "[[settings]]\nid = \"a\"\ntitle = \"x\"\ntype = \"text\"\n[[settings]]\nid = \"a\"\ntitle = \"y\"\ntype = \"text\"\n",
        ] {
            assert!(Manifest::parse(&format!("{base}{bad}")).is_err(), "{bad}");
        }
    }
}
