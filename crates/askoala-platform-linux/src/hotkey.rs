//! The global shortcut that toggles Askoala, kept as a GNOME custom
//! keyboard shortcut (Settings → Keyboard → Custom Shortcuts).
//!
//! An existing custom shortcut that already runs `askoala --toggle` is
//! reused, so a binding the user made by hand is edited instead of
//! duplicated. Otherwise Askoala adds its own entry under
//! `custom-keybindings/askoala/`. No other entry is ever changed, and a
//! binding taken by GNOME or another shortcut is refused.

use std::process::Command;

const MEDIA_KEYS: &str = "org.gnome.settings-daemon.plugins.media-keys";
const CUSTOM: &str = "org.gnome.settings-daemon.plugins.media-keys.custom-keybinding";
const OWN_PATH: &str = "/org/gnome/settings-daemon/plugins/media-keys/custom-keybindings/askoala/";
const TRANSLATE_PATH: &str =
    "/org/gnome/settings-daemon/plugins/media-keys/custom-keybindings/askoala-translate/";
/// Schemas whose keys hold GNOME's built-in shortcuts.
const SYSTEM_SCHEMAS: &[&str] = &[
    "org.gnome.desktop.wm.keybindings",
    "org.gnome.shell.keybindings",
    "org.gnome.mutter.keybindings",
    "org.gnome.mutter.wayland.keybindings",
    MEDIA_KEYS,
];

/// A custom shortcut as GNOME stores it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CustomShortcut {
    pub path: String,
    pub name: String,
    pub command: String,
    /// GTK accelerator, e.g. `<Alt>space`; empty when disabled.
    pub binding: String,
}

impl CustomShortcut {
    /// Runs `askoala --toggle` without a command, i.e. opens the launcher.
    #[must_use]
    pub fn toggles_askoala(&self) -> bool {
        let words: Vec<&str> = self.command.split_whitespace().collect();
        words
            .first()
            .is_some_and(|program| program.rsplit('/').next() == Some("askoala"))
            && words.contains(&"--toggle")
            && !words.contains(&"--plugin")
    }

    /// Runs `askoala` with `--plugin ai.translate` and `--selection`.
    #[must_use]
    pub fn triggers_translate(&self) -> bool {
        let words: Vec<&str> = self.command.split_whitespace().collect();
        let is_askoala = words
            .first()
            .is_some_and(|program| program.rsplit('/').next() == Some("askoala"));
        let targets_translate = words
            .windows(2)
            .any(|pair| pair[0] == "--plugin" && pair[1] == "ai.translate")
            || words.contains(&"--plugin=ai.translate");
        is_askoala && targets_translate && words.contains(&"--selection")
    }
}

/// `Alt+Space` → `<Alt>space`.
///
/// # Errors
///
/// Returns a message for the form field.
pub fn parse(input: &str) -> Result<String, String> {
    let parts: Vec<&str> = input
        .split('+')
        .map(str::trim)
        .filter(|part| !part.is_empty())
        .collect();
    let Some((key, modifiers)) = parts.split_last() else {
        return Err("Type a shortcut such as Alt+Space".to_owned());
    };
    let mut accelerator = String::new();
    for modifier in modifiers {
        let name = match modifier.to_ascii_lowercase().as_str() {
            "ctrl" | "control" | "primary" => "<Control>",
            "alt" => "<Alt>",
            "shift" => "<Shift>",
            "super" | "win" | "meta" => "<Super>",
            other => {
                return Err(format!(
                    "Unknown modifier “{other}”; use Ctrl, Alt, Shift or Super"
                ));
            }
        };
        if !accelerator.contains(name) {
            accelerator.push_str(name);
        }
    }
    let lower = key.to_ascii_lowercase();
    let key = match lower.as_str() {
        "space" => "space".to_owned(),
        "enter" | "return" => "Return".to_owned(),
        "tab" => "Tab".to_owned(),
        "esc" | "escape" => "Escape".to_owned(),
        "backspace" => "BackSpace".to_owned(),
        "delete" | "del" => "Delete".to_owned(),
        _ if lower.len() == 1 && lower.chars().all(|c| c.is_ascii_alphanumeric()) => lower,
        _ if lower.starts_with('f')
            && lower[1..]
                .parse::<u8>()
                .is_ok_and(|n| (1..=24).contains(&n)) =>
        {
            lower.to_uppercase()
        }
        _ => return Err(format!("Unsupported key “{key}”")),
    };
    if accelerator.is_empty() && !key.starts_with('F') {
        return Err("Add Ctrl, Alt or Super so typing does not trigger it".to_owned());
    }
    accelerator.push_str(&key);
    Ok(accelerator)
}

/// `<Alt>space` → `Alt+Space`.
#[must_use]
pub fn display(accelerator: &str) -> String {
    let (modifiers, key) = split(accelerator);
    let mut parts: Vec<String> = modifiers
        .iter()
        .map(|modifier| match modifier.as_str() {
            "control" | "primary" | "ctrl" => "Ctrl".to_owned(),
            "alt" => "Alt".to_owned(),
            "shift" => "Shift".to_owned(),
            "super" => "Super".to_owned(),
            other => other.to_owned(),
        })
        .collect();
    let mut chars = key.chars();
    parts.push(chars.next().map_or_else(String::new, |first| {
        first.to_uppercase().chain(chars).collect()
    }));
    parts.join("+")
}

/// Modifiers (lowercase, sorted) and key (lowercase).
fn split(accelerator: &str) -> (Vec<String>, String) {
    let mut modifiers = Vec::new();
    let mut rest = accelerator.trim();
    while let Some(inner) = rest.strip_prefix('<') {
        let Some((modifier, after)) = inner.split_once('>') else {
            break;
        };
        let modifier = modifier.to_ascii_lowercase();
        modifiers.push(if modifier == "primary" || modifier == "ctrl" {
            "control".to_owned()
        } else {
            modifier
        });
        rest = after;
    }
    modifiers.sort();
    modifiers.dedup();
    (modifiers, rest.to_ascii_lowercase())
}

fn same(a: &str, b: &str) -> bool {
    !a.is_empty() && !b.is_empty() && split(a) == split(b)
}

fn gsettings(arguments: &[&str]) -> Result<String, String> {
    let output = Command::new("gsettings")
        .args(arguments)
        .output()
        .map_err(|error| format!("cannot run gsettings: {error}"))?;
    if output.status.success() {
        Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
    } else {
        Err(String::from_utf8_lossy(&output.stderr).trim().to_owned())
    }
}

/// `'text'` as printed by gsettings → `text`.
fn unquote(value: &str) -> String {
    let value = value.trim();
    let inner = value
        .strip_prefix('\'')
        .and_then(|rest| rest.strip_suffix('\''))
        .or_else(|| {
            value
                .strip_prefix('"')
                .and_then(|rest| rest.strip_suffix('"'))
        })
        .unwrap_or(value);
    inner
        .replace("\\n", "\n")
        .replace("\\'", "'")
        .replace("\\\\", "\\")
}

/// A `GVariant` string literal.
fn quote(text: &str) -> String {
    format!("'{}'", text.replace('\\', "\\\\").replace('\'', "\\'"))
}

/// Strings inside a gsettings array such as `['a', 'b']` or `@as []`.
fn strings(array: &str) -> Vec<String> {
    let mut items = Vec::new();
    let mut current = String::new();
    let mut quoted = false;
    let mut escaped = false;
    for c in array.chars() {
        match (quoted, escaped, c) {
            (true, true, c) => {
                current.push(c);
                escaped = false;
            }
            (true, false, '\\') => escaped = true,
            (true, false, '\'') => {
                items.push(std::mem::take(&mut current));
                quoted = false;
            }
            (true, false, c) => current.push(c),
            (false, _, '\'') => quoted = true,
            _ => {}
        }
    }
    items
}

fn custom_paths() -> Result<Vec<String>, String> {
    Ok(strings(&gsettings(&[
        "get",
        MEDIA_KEYS,
        "custom-keybindings",
    ])?))
}

fn read_custom(path: &str) -> Result<CustomShortcut, String> {
    let schema = format!("{CUSTOM}:{path}");
    let get = |key: &str| gsettings(&["get", &schema, key]).map(|value| unquote(&value));
    Ok(CustomShortcut {
        path: path.to_owned(),
        name: get("name")?,
        command: get("command")?,
        binding: get("binding")?,
    })
}

/// All custom shortcuts.
///
/// # Errors
///
/// Fails when gsettings is unavailable.
pub fn custom_shortcuts() -> Result<Vec<CustomShortcut>, String> {
    custom_paths()?
        .iter()
        .map(|path| read_custom(path))
        .collect()
}

/// The shortcut that opens Askoala, if any.
///
/// # Errors
///
/// Fails when gsettings is unavailable.
pub fn current() -> Result<Option<CustomShortcut>, String> {
    Ok(custom_shortcuts()?
        .into_iter()
        .find(CustomShortcut::toggles_askoala))
}

/// The shortcut that triggers AI Translate on the current selection, if any.
///
/// # Errors
///
/// Fails when gsettings is unavailable.
pub fn current_translate() -> Result<Option<CustomShortcut>, String> {
    Ok(custom_shortcuts()?
        .into_iter()
        .find(CustomShortcut::triggers_translate))
}

/// Who else uses `accelerator`, as a name for the error message.
fn conflict(accelerator: &str, own_path: Option<&str>) -> Result<Option<String>, String> {
    for shortcut in custom_shortcuts()? {
        if Some(shortcut.path.as_str()) != own_path && same(&shortcut.binding, accelerator) {
            return Ok(Some(format!("the custom shortcut “{}”", shortcut.name)));
        }
    }
    for schema in SYSTEM_SCHEMAS {
        // Schemas that do not exist on this GNOME version are skipped.
        let Ok(listing) = gsettings(&["list-recursively", schema]) else {
            continue;
        };
        for line in listing.lines() {
            let mut fields = line.splitn(3, ' ');
            let (Some(_), Some(key), Some(value)) = (fields.next(), fields.next(), fields.next())
            else {
                continue;
            };
            let bindings = if value.trim_start().starts_with('[') || value.starts_with('@') {
                strings(value)
            } else {
                vec![unquote(value)]
            };
            if bindings.iter().any(|binding| same(binding, accelerator)) {
                return Ok(Some(format!("GNOME ({key})")));
            }
        }
    }
    Ok(None)
}

fn add_own_entry(own_path: &str, name: &str, command: &str) -> Result<(), String> {
    let mut paths = custom_paths()?;
    if !paths.iter().any(|path| path == own_path) {
        paths.push(own_path.to_owned());
        let list = format!(
            "[{}]",
            paths
                .iter()
                .map(|path| quote(path))
                .collect::<Vec<_>>()
                .join(", ")
        );
        gsettings(&["set", MEDIA_KEYS, "custom-keybindings", &list])?;
    }
    let schema = format!("{CUSTOM}:{own_path}");
    gsettings(&["set", &schema, "name", &quote(name)])?;
    gsettings(&["set", &schema, "command", &quote(command)])?;
    Ok(())
}

fn set_binding(
    existing: Option<&CustomShortcut>,
    own_path: &str,
    name: &str,
    accelerator: &str,
    command: &str,
) -> Result<(), String> {
    if !accelerator.is_empty()
        && let Some(owner) = conflict(accelerator, existing.map(|shortcut| shortcut.path.as_str()))?
    {
        return Err(format!(
            "{} is already used by {owner}",
            display(accelerator)
        ));
    }
    let path = if let Some(shortcut) = existing {
        shortcut.path.clone()
    } else {
        if accelerator.is_empty() {
            return Ok(());
        }
        add_own_entry(own_path, name, command)?;
        own_path.to_owned()
    };
    let schema = format!("{CUSTOM}:{path}");
    gsettings(&["set", &schema, "binding", &quote(accelerator)])?;
    Ok(())
}

/// Binds `accelerator` to `command`, reusing the existing Askoala entry.
/// An empty accelerator disables the shortcut.
///
/// # Errors
///
/// Returns a message when the binding is taken or gsettings fails.
pub fn set(accelerator: &str, command: &str) -> Result<(), String> {
    set_binding(
        current()?.as_ref(),
        OWN_PATH,
        "Askoala",
        accelerator,
        command,
    )
}

/// Binds `accelerator` to `command` for translating selected text.
/// An empty accelerator disables the shortcut.
///
/// # Errors
///
/// Returns a message when the binding is taken or gsettings fails.
pub fn set_translate(accelerator: &str, command: &str) -> Result<(), String> {
    set_binding(
        current_translate()?.as_ref(),
        TRANSLATE_PATH,
        "Askoala Translate Selection",
        accelerator,
        command,
    )
}

#[cfg(test)]
mod tests {
    use super::{CustomShortcut, display, parse, quote, same, strings, unquote};

    #[test]
    fn parses_and_displays_accelerators() {
        assert_eq!(parse("Alt+Space").as_deref(), Ok("<Alt>space"));
        assert_eq!(
            parse("ctrl + shift + k").as_deref(),
            Ok("<Control><Shift>k")
        );
        assert_eq!(parse("Super+F12").as_deref(), Ok("<Super>F12"));
        assert_eq!(parse("F9").as_deref(), Ok("F9"));
        assert!(parse("space").is_err(), "needs a modifier");
        assert!(parse("Hyper+a").is_err());
        assert!(parse("Alt+PageFoo").is_err());
        assert!(parse("").is_err());
        assert_eq!(display("<Alt>space"), "Alt+Space");
        assert_eq!(display("<Primary><Shift>k"), "Ctrl+Shift+K");
        assert!(same("<Primary><Alt>T", "<Alt><Control>t"));
        assert!(!same("<Alt>space", "<Super>space"));
        assert!(!same("", ""));
    }

    #[test]
    fn reads_and_writes_gvariant_text() {
        assert_eq!(strings("['<Super>a', '<Alt>F4']"), ["<Super>a", "<Alt>F4"]);
        assert!(strings("@as []").is_empty());
        assert_eq!(unquote("'askoala --toggle\\n'"), "askoala --toggle\n");
        assert_eq!(quote("it's \\ here"), "'it\\'s \\\\ here'");
        assert_eq!(unquote(&quote("it's")), "it's");
    }

    #[test]
    fn recognizes_the_launcher_shortcut() {
        let shortcut = |command: &str| CustomShortcut {
            path: String::new(),
            name: String::new(),
            command: command.to_owned(),
            binding: String::new(),
        };
        assert!(shortcut("askoala --toggle\n").toggles_askoala());
        assert!(shortcut("/home/me/.local/bin/askoala --toggle").toggles_askoala());
        assert!(!shortcut("askoala --toggle --plugin clip-stack").toggles_askoala());
        assert!(!shortcut("ulauncher-toggle").toggles_askoala());
        assert!(
            shortcut("/home/me/.local/bin/askoala --toggle --plugin ai.translate --selection")
                .triggers_translate()
        );
        assert!(!shortcut("askoala --toggle --plugin ai.translate").triggers_translate());
        assert!(!shortcut("askoala --toggle").triggers_translate());
    }
}

/// Reads (never writes) the live GNOME settings: `cargo test -- --ignored live`.
#[cfg(test)]
#[test]
#[ignore = "reads the session's GNOME settings"]
fn live_settings_are_readable() {
    let current = current().unwrap();
    eprintln!("current: {current:?}");
    let own = current.as_ref().map(|shortcut| shortcut.path.as_str());
    eprintln!(
        "<Control>space: {:?}",
        conflict("<Control>space", own).unwrap()
    );
    eprintln!("<Super>a: {:?}", conflict("<Super>a", own).unwrap());
    eprintln!("<Alt>space: {:?}", conflict("<Alt>space", own).unwrap());
    eprintln!(
        "<Control><Alt>F11: {:?}",
        conflict("<Control><Alt>F11", own).unwrap()
    );
}
