//! Key bindings and the built-in `shortcuts` command that lists them.
//!
//! [`keymap!`] declares each binding once; the same table registers the
//! GPUI bindings and feeds the command, so the list cannot drift.

use askoala_core::{
    provider::{ArgumentMode, CommandInfo, Provider, QueryContext},
    view::{Detail, Icon, ListItem, ListView, Status, View},
};

pub const COMMAND_ID: &str = "shortcuts";

/// One documented row; `keys` use GPUI syntax (`ctrl-shift-left`).
#[derive(Clone, Copy, Debug)]
pub struct Shortcut {
    pub group: &'static str,
    pub title: &'static str,
    pub keys: &'static [&'static str],
}

/// `keymap!(TABLE, bindings_fn, "Context", { "Group" => "Title": Action => ["key", …]; … })`
macro_rules! keymap {
    ($table:ident, $bindings:ident, $context:literal, {
        $($group:literal => $title:literal: $action:expr => [$($key:literal),+ $(,)?];)*
    }) => {
        pub(crate) static $table: &[$crate::shortcuts::Shortcut] = &[
            $($crate::shortcuts::Shortcut { group: $group, title: $title, keys: &[$($key),+] },)*
        ];

        pub(crate) fn $bindings() -> Vec<gpui::KeyBinding> {
            vec![$($(gpui::KeyBinding::new($key, $action, Some($context)),)+)*]
        }
    };
}
pub(crate) use keymap;

/// `ctrl-shift-left` → `Ctrl+Shift+←`.
#[must_use]
pub fn display(keys: &str) -> String {
    keys.split('-')
        .map(|part| match part {
            "ctrl" => "Ctrl".to_owned(),
            "shift" => "Shift".to_owned(),
            "alt" => "Alt".to_owned(),
            "left" => "←".to_owned(),
            "right" => "→".to_owned(),
            "up" => "↑".to_owned(),
            "down" => "↓".to_owned(),
            "pageup" => "PgUp".to_owned(),
            "pagedown" => "PgDn".to_owned(),
            "escape" => "Esc".to_owned(),
            other => {
                let mut chars = other.chars();
                chars.next().map_or_else(String::new, |first| {
                    first.to_uppercase().chain(chars).collect()
                })
            }
        })
        .collect::<Vec<_>>()
        .join("+")
}

/// Every documented binding, launcher keys first.
fn all() -> impl Iterator<Item = &'static Shortcut> {
    crate::LAUNCHER_SHORTCUTS
        .iter()
        .chain(std::iter::once(&crate::LEAVE_COMMAND))
        .chain(crate::text_input::TEXT_SHORTCUTS)
        .chain(crate::form::FORM_SHORTCUTS)
        .chain(crate::form::CHOICE_SHORTCUTS)
}

/// The system-wide hotkey is GNOME's, not ours; listed for discoverability.
static GLOBAL: Shortcut = Shortcut {
    group: "Global",
    title: "Show or hide Askoala",
    keys: &[],
};

pub struct ShortcutsProvider;

impl Provider for ShortcutsProvider {
    fn info(&self) -> CommandInfo {
        CommandInfo {
            id: COMMAND_ID.to_owned(),
            name: "Keyboard Shortcuts".to_owned(),
            description: "Keys of the launcher and its input (Ctrl+/)".to_owned(),
            aliases: vec!["keys".to_owned()],
            argument_mode: ArgumentMode::Optional,
            icon: Some(Icon::Glyph("⌨".to_owned())),
        }
    }

    fn query(&self, query: &str, cx: &QueryContext) {
        let filter = query.trim().to_lowercase();
        let items = std::iter::once(&GLOBAL)
            .chain(all())
            .filter_map(|shortcut| {
                let keys: Vec<String> = shortcut.keys.iter().map(|keys| display(keys)).collect();
                let text = format!(
                    "{} {} {} {}",
                    shortcut.title,
                    shortcut.group,
                    keys.join(" "),
                    shortcut.keys.join(" ")
                )
                .to_lowercase();
                (filter.is_empty() || text.contains(&filter)).then(|| item(shortcut, &keys))
            })
            .collect();
        cx.send(
            Some(View::List(ListView {
                items,
                empty_text: Some(format!("No shortcut matches “{}”", query.trim())),
                show_detail: false,
            })),
            Status::Ready,
        );
    }
}

fn item(shortcut: &Shortcut, keys: &[String]) -> ListItem {
    let (subtitle, accessories) = if shortcut.keys.is_empty() {
        (
            "Bind `askoala --toggle` in Settings → Keyboard → Custom Shortcuts".to_owned(),
            vec!["GNOME".to_owned()],
        )
    } else {
        (shortcut.group.to_owned(), vec![keys.join("  ·  ")])
    };
    ListItem {
        id: format!("{}:{}", shortcut.group, shortcut.title),
        title: shortcut.title.to_owned(),
        subtitle: Some(subtitle.clone()),
        accessories,
        detail: Some(Detail {
            image: None,
            body: subtitle,
            metadata: Vec::new(),
        }),
        ..ListItem::default()
    }
}

#[cfg(test)]
mod tests {
    use super::{all, display};

    #[test]
    fn formats_gpui_keystrokes() {
        assert_eq!(display("ctrl-shift-left"), "Ctrl+Shift+←");
        assert_eq!(display("ctrl-u"), "Ctrl+U");
        assert_eq!(display("alt-backspace"), "Alt+Backspace");
        assert_eq!(display("escape"), "Esc");
        assert_eq!(display("ctrl-/"), "Ctrl+/");
    }

    #[test]
    fn every_documented_key_parses_and_appears_once() {
        let mut seen = std::collections::HashSet::new();
        for shortcut in all() {
            for keys in shortcut.keys {
                assert!(gpui::Keystroke::parse(keys).is_ok(), "{keys}");
                // Each key context is its own namespace.
                let within =
                    |table: &[super::Shortcut]| table.iter().any(|row| std::ptr::eq(row, shortcut));
                let group = if within(crate::text_input::TEXT_SHORTCUTS) {
                    "text"
                } else if within(crate::form::FORM_SHORTCUTS) {
                    "form"
                } else if within(crate::form::CHOICE_SHORTCUTS) {
                    "choice"
                } else {
                    "launcher"
                };
                assert!(seen.insert((group, *keys)), "{keys} bound twice in {group}");
            }
        }
    }
}
