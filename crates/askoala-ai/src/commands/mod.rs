//! Shared helpers for built-in AI commands (setup gate, common settings
//! actions, and connection testing).

pub mod chat;
pub mod translate;

use askoala_core::view::{Action, Detail, Icon, ListItem, ListView, Status, View};

use crate::{
    config::{ConfigStore, ResolvedConfig},
    forms,
};

pub const ACTION_TEST_CONNECTION: &str = "ai:test-connection";

/// Sends a setup prompt view when mandatory plugin-level AI configuration is
/// missing, returning `true` if handled.
#[must_use]
pub fn send_setup_if_needed(
    store: &ConfigStore,
    command_title: &str,
    notice: Option<String>,
    cx: &askoala_core::provider::QueryContext,
) -> bool {
    let missing = store.missing_plugin_fields();
    if missing.is_empty() {
        return false;
    }
    let mut items = Vec::new();
    if let Some(notice) = notice {
        items.push(ListItem {
            id: "ai:notice".to_owned(),
            title: notice,
            icon: Some(Icon::Glyph("✓".to_owned())),
            ..ListItem::default()
        });
    }
    items.push(ListItem {
        id: "ai:setup".to_owned(),
        title: "Set up AI Provider…".to_owned(),
        subtitle: Some(format!("Required before using {command_title}")),
        icon: Some(Icon::Glyph("✦".to_owned())),
        accessories: vec!["Setup".to_owned()],
        detail: Some(Detail {
            image: None,
            body: format!(
                "Configure the default AI provider once; every AI command uses it automatically \
                 unless overridden.\n\nMissing required settings: {}.",
                missing.join(", ")
            ),
            metadata: vec![
                ("Missing".to_owned(), missing.join(", ")),
                ("Config File".to_owned(), store.path().display().to_string()),
                ("API Keys".to_owned(), store.secrets().describe()),
            ],
        }),
        actions: vec![Action::form(
            "setup",
            "Set up AI Provider…",
            forms::plugin_settings_form(store),
        )],
    });
    cx.send(
        Some(View::List(ListView {
            items,
            empty_text: None,
            show_detail: true,
        })),
        Status::Ready,
    );
    true
}

/// Standard settings and connection-test actions appended to every AI command's
/// `Ctrl+K` action panel.
#[must_use]
pub fn settings_actions(
    store: &ConfigStore,
    command_key: &str,
    command_title: &str,
) -> Vec<Action> {
    vec![
        Action::form(
            "ai:command-settings",
            format!("{command_title} Model Override…"),
            forms::command_settings_form(store, command_key, command_title),
        ),
        Action::form(
            "ai:plugin-settings",
            "AI Provider Settings…",
            forms::plugin_settings_form(store),
        ),
        Action::provider(ACTION_TEST_CONNECTION, "Test Connection"),
    ]
}

/// Formats model / protocol metadata rows for a resolved config.
#[must_use]
pub fn config_metadata(config: &ResolvedConfig, command_key: &str) -> Vec<(String, String)> {
    vec![
        ("Model".to_owned(), config.model.clone()),
        ("Protocol".to_owned(), config.protocol.title().to_owned()),
        (
            "Config".to_owned(),
            if config.overridden {
                format!("{command_key} override")
            } else {
                "plugin default".to_owned()
            },
        ),
    ]
}
