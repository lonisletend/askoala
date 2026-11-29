//! Descriptions of Askoala's own settings (`docs/design.md` section 10.1).
//!
//! The settings command, its forms, validation and writing back to
//! `config.toml` are all driven by [`SETTINGS`]; adding a setting means
//! adding a field to [`crate::AppConfig`] and one entry here.

use toml::Value;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Section {
    General,
    Appearance,
    Clipboard,
    Plugins,
}

impl Section {
    #[must_use]
    pub const fn title(self) -> &'static str {
        match self {
            Self::General => "General",
            Self::Appearance => "Appearance",
            Self::Clipboard => "Clipboard",
            Self::Plugins => "Plugins",
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Kind {
    Bool,
    /// One of `(value, title)`.
    Choice(&'static [(&'static str, &'static str)]),
    /// Stored as `value * scale`; shown and entered in `unit`.
    Integer {
        min: i64,
        max: i64,
        scale: i64,
        unit: &'static str,
    },
    /// A systemd size such as `512M`, or empty for none.
    Size,
    /// Comma-separated in the form, an array in the file.
    List,
    /// Edited on another page, e.g. the Themes command.
    Command(&'static str),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Apply {
    /// Takes effect at once (or on the next show).
    Live,
    /// Needs Askoala to restart.
    Restart,
}

#[derive(Clone, Copy, Debug)]
pub struct Setting {
    /// `section.name` in `config.toml`.
    pub key: &'static str,
    pub section: Section,
    pub title: &'static str,
    pub description: &'static str,
    pub kind: Kind,
    pub apply: Apply,
    /// Ask before turning it on.
    pub confirm: Option<&'static str>,
}

const fn setting(
    key: &'static str,
    section: Section,
    title: &'static str,
    description: &'static str,
    kind: Kind,
) -> Setting {
    Setting {
        key,
        section,
        title,
        description,
        kind,
        apply: Apply::Live,
        confirm: None,
    }
}

const fn restart(mut setting: Setting) -> Setting {
    setting.apply = Apply::Restart;
    setting
}

pub static SETTINGS: &[Setting] = &[
    setting(
        "window.hide_on_focus_loss",
        Section::General,
        "Hide When Focus Is Lost",
        "Close the launcher when another window takes focus.",
        Kind::Bool,
    ),
    setting(
        "window.restore_query_seconds",
        Section::General,
        "Keep Search Text",
        "After Escape or focus loss, reopening within this time restores what you typed. 0 always starts empty.",
        Kind::Integer {
            min: 0,
            max: 3600,
            scale: 1,
            unit: "seconds",
        },
    ),
    setting(
        "window.compact_mode",
        Section::General,
        "Compact Mode",
        "Show only the search bar and footer when opened; expand the list once you start typing.",
        Kind::Bool,
    ),
    setting(
        "window.vertical_position",
        Section::General,
        "Vertical Position",
        "Vertical position on screen as a percentage (0% top, 50% center). Needs the Askoala GNOME extension.",
        Kind::Integer {
            min: 0,
            max: 100,
            scale: 1,
            unit: "%",
        },
    ),
    setting(
        "updates.auto_check",
        Section::General,
        "Check for Updates Automatically",
        "Periodically check GitHub Releases in the background once per day.",
        Kind::Bool,
    ),
    setting(
        "appearance.theme",
        Section::Appearance,
        "Theme",
        "System follows GNOME's light or dark style. Opens the theme list with a live preview.",
        Kind::Command("themes"),
    ),
    setting(
        "clipboard.record",
        Section::Clipboard,
        "Record Clipboard History",
        "Keep text you copy so Clipboard History can paste it again.",
        Kind::Bool,
    ),
    setting(
        "clipboard.retention_days",
        Section::Clipboard,
        "Keep History For",
        "Older entries are deleted.",
        Kind::Integer {
            min: 1,
            max: 3650,
            scale: 1,
            unit: "days",
        },
    ),
    setting(
        "clipboard.max_items",
        Section::Clipboard,
        "Maximum Entries",
        "The oldest entries go first when the history is full.",
        Kind::Integer {
            min: 10,
            max: 100_000,
            scale: 1,
            unit: "entries",
        },
    ),
    setting(
        "clipboard.max_item_bytes",
        Section::Clipboard,
        "Largest Entry",
        "Larger copies are not recorded.",
        Kind::Integer {
            min: 1,
            max: 1024,
            scale: 1024,
            unit: "KiB",
        },
    ),
    setting(
        "clipboard.skip_secrets",
        Section::Clipboard,
        "Skip Passwords",
        "Ignore copies a password manager marks as secret (KeePassXC, KDE).",
        Kind::Bool,
    ),
    setting(
        "clipboard.exclude_apps",
        Section::Clipboard,
        "Ignored Apps",
        "Desktop ids whose copies are never recorded, e.g. org.keepassxc.KeePassXC.",
        Kind::List,
    ),
    Setting {
        confirm: Some(
            "Without the sandbox, plugins can read every file in your home directory. \
             Only allow this if bubblewrap cannot work on this system.",
        ),
        ..restart(setting(
            "plugins.allow_unsandboxed",
            Section::Plugins,
            "Allow Plugins Without Sandbox",
            "Run plugins unisolated when bubblewrap is unavailable.",
            Kind::Bool,
        ))
    },
    Setting {
        confirm: Some(
            "Secrets such as API keys will be stored unencrypted in a file only you can read. \
             Use this only when no system keyring (GNOME Keyring, KeePassXC) is available.",
        ),
        ..restart(setting(
            "plugins.allow_plaintext_secrets",
            Section::Plugins,
            "Allow Plain-Text Secrets",
            "Store plugin secrets in a private file when no system keyring is running.",
            Kind::Bool,
        ))
    },
    restart(setting(
        "plugins.memory_max",
        Section::Plugins,
        "Plugin Memory Limit",
        "Per plugin, e.g. 512M or 1G; empty for no limit.",
        Kind::Size,
    )),
    restart(setting(
        "plugins.tasks_max",
        Section::Plugins,
        "Plugin Thread Limit",
        "Processes and threads per plugin; 0 for no limit.",
        Kind::Integer {
            min: 0,
            max: 4096,
            scale: 1,
            unit: "tasks",
        },
    )),
];

#[must_use]
pub fn find(key: &str) -> Option<&'static Setting> {
    SETTINGS.iter().find(|setting| setting.key == key)
}

impl Setting {
    /// The value as a user reads it.
    #[must_use]
    pub fn display(&self, value: Option<&Value>) -> String {
        match (self.kind, value) {
            (Kind::Bool, Some(Value::Boolean(on))) => if *on { "On" } else { "Off" }.to_owned(),
            (Kind::Choice(options), Some(Value::String(value))) => options
                .iter()
                .find(|(option, _)| option == value)
                .map_or_else(|| value.clone(), |(_, title)| (*title).to_owned()),
            (Kind::Integer { scale, unit, .. }, Some(Value::Integer(value))) => {
                format!("{} {unit}", value / scale.max(1))
            }
            (Kind::Size, Some(Value::String(value))) if value.is_empty() => "No limit".to_owned(),
            (Kind::List, Some(Value::Array(items))) if items.is_empty() => "None".to_owned(),
            (Kind::List, Some(Value::Array(items))) => items
                .iter()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>()
                .join(", "),
            (Kind::Command(_), Some(Value::String(value))) => {
                let mut chars = value.chars();
                chars.next().map_or_else(String::new, |first| {
                    first.to_uppercase().chain(chars).collect()
                })
            }
            (_, Some(Value::String(value))) => value.clone(),
            (_, Some(other)) => other.to_string(),
            (_, None) => String::new(),
        }
    }

    /// The text a form field starts with.
    #[must_use]
    pub fn edit_text(&self, value: Option<&Value>) -> String {
        match (self.kind, value) {
            (Kind::Integer { scale, .. }, Some(Value::Integer(value))) => {
                (value / scale.max(1)).to_string()
            }
            (Kind::List, Some(Value::Array(items))) => items
                .iter()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>()
                .join(", "),
            (_, Some(Value::String(value))) => value.clone(),
            _ => String::new(),
        }
    }

    /// Parses what the user entered into the stored value.
    ///
    /// # Errors
    ///
    /// Returns a message for the form field.
    pub fn parse(&self, input: &str) -> Result<Value, String> {
        let input = input.trim();
        match self.kind {
            Kind::Bool => match input {
                "true" | "on" => Ok(Value::Boolean(true)),
                "false" | "off" => Ok(Value::Boolean(false)),
                _ => Err("Choose On or Off".to_owned()),
            },
            Kind::Choice(options) => options
                .iter()
                .find(|(value, _)| *value == input)
                .map(|(value, _)| Value::String((*value).to_owned()))
                .ok_or_else(|| "Choose one of the options".to_owned()),
            Kind::Integer {
                min,
                max,
                scale,
                unit,
            } => {
                let number: i64 = input
                    .parse()
                    .map_err(|_| format!("Enter a whole number of {unit}"))?;
                if !(min..=max).contains(&number) {
                    return Err(format!("Enter {min}–{max} {unit}"));
                }
                Ok(Value::Integer(number * scale))
            }
            Kind::Size => {
                let digits = input.trim_end_matches(['K', 'M', 'G', 'T', 'k', 'm', 'g', 't']);
                let valid = input.is_empty()
                    || (!digits.is_empty()
                        && digits.bytes().all(|byte| byte.is_ascii_digit())
                        && input.len() - digits.len() <= 1);
                if valid {
                    Ok(Value::String(input.to_uppercase()))
                } else {
                    Err("Use a size such as 512M or 1G, or leave it empty".to_owned())
                }
            }
            Kind::List => Ok(Value::Array(
                input
                    .split([',', '\n'])
                    .map(str::trim)
                    .filter(|item| !item.is_empty())
                    .map(|item| Value::String(item.to_owned()))
                    .collect(),
            )),
            Kind::Command(_) => Err("This setting has its own page".to_owned()),
        }
    }
}

#[cfg(test)]
mod tests {
    use toml::Value;

    use super::{SETTINGS, find};
    use crate::AppConfig;

    #[test]
    fn every_setting_exists_in_the_config() {
        let defaults = AppConfig::default();
        for setting in SETTINGS {
            assert!(
                defaults.value(setting.key).is_some(),
                "{} is not in AppConfig",
                setting.key
            );
        }
    }

    #[test]
    fn parses_and_displays_each_kind() {
        let size = find("clipboard.max_item_bytes").unwrap();
        assert_eq!(size.parse("256"), Ok(Value::Integer(256 * 1024)));
        assert_eq!(size.display(Some(&Value::Integer(256 * 1024))), "256 KiB");
        assert_eq!(size.edit_text(Some(&Value::Integer(256 * 1024))), "256");
        assert!(size.parse("0").is_err());
        assert!(size.parse("lots").is_err());

        let memory = find("plugins.memory_max").unwrap();
        assert_eq!(memory.parse("1g"), Ok(Value::String("1G".to_owned())));
        assert_eq!(memory.parse(""), Ok(Value::String(String::new())));
        assert!(memory.parse("1GB").is_err());
        assert!(memory.parse("M").is_err());

        let apps = find("clipboard.exclude_apps").unwrap();
        let parsed = apps.parse("a.b, c.d ,,").unwrap();
        assert_eq!(apps.display(Some(&parsed)), "a.b, c.d");

        let theme = find("appearance.theme").unwrap();
        assert_eq!(
            theme.display(Some(&Value::String("system".to_owned()))),
            "System"
        );
    }
}
