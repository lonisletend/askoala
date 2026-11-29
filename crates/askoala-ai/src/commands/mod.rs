//! Shared helpers for built-in AI commands (setup gate, quick profile switching
//! actions, and connection testing).

pub mod chat;
pub mod providers;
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
    let Some(reason) = store.missing_plugin_reason() else {
        return false;
    };
    let file = store.load().unwrap_or_default();
    let mut items = Vec::new();
    if let Some(notice) = notice {
        items.push(ListItem {
            id: "ai:notice".to_owned(),
            title: notice,
            icon: Some(Icon::Glyph("✓".to_owned())),
            ..ListItem::default()
        });
    }

    let setup_item = build_setup_item(store, command_title, &reason, &file);
    items.push(setup_item);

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

fn build_setup_item(
    store: &ConfigStore,
    command_title: &str,
    reason: &str,
    file: &crate::config::AiConfigFile,
) -> ListItem {
    if file.profiles.is_empty() {
        return ListItem {
            id: "ai:setup".to_owned(),
            title: "Add AI Provider Profile…".to_owned(),
            subtitle: Some(format!("Required before using {command_title}")),
            icon: Some(Icon::Glyph("✦".to_owned())),
            accessories: vec!["Setup".to_owned()],
            detail: Some(Detail {
                image: None,
                body: format!(
                    "Add one or more named AI provider profiles in **AI Providers** (`aip`), \
                     test connectivity before saving, and select a plugin default.\n\n\
                     Status: {reason}."
                ),
                metadata: vec![
                    ("Config File".to_owned(), store.path().display().to_string()),
                    ("API Keys".to_owned(), store.secrets().describe()),
                ],
            }),
            actions: vec![Action::form(
                "add-profile",
                "Add AI Provider Profile…",
                forms::add_profile_form(store),
            )],
        };
    }
    if let Some(default) = file.default_profile() {
        return ListItem {
            id: "ai:fix-default".to_owned(),
            title: format!("Edit Default Provider “{}”…", default.name),
            subtitle: Some(reason.to_owned()),
            icon: Some(Icon::Glyph("✦".to_owned())),
            accessories: vec!["Fix".to_owned()],
            detail: Some(Detail {
                image: None,
                body: format!("{reason}.\n\nUpdate the profile or select another default."),
                metadata: vec![
                    ("Default".to_owned(), default.name.clone()),
                    ("API Keys".to_owned(), store.secrets().describe()),
                ],
            }),
            actions: vec![
                Action::form(
                    "edit-default",
                    "Edit Default Provider…",
                    forms::edit_profile_form(store, &default.id),
                ),
                Action::form(
                    "select-default",
                    "Select Default Provider…",
                    forms::default_profile_form(store),
                ),
            ],
        };
    }
    ListItem {
        id: "ai:select-default".to_owned(),
        title: "Select Default AI Provider…".to_owned(),
        subtitle: Some(format!("Required before using {command_title}")),
        icon: Some(Icon::Glyph("✦".to_owned())),
        accessories: vec!["Setup".to_owned()],
        detail: Some(Detail {
            image: None,
            body: format!(
                "Plugin level must select a default provider profile.\n\nStatus: {reason}."
            ),
            metadata: vec![("Profiles".to_owned(), file.profiles.len().to_string())],
        }),
        actions: vec![
            Action::form(
                "select-default",
                "Select Default AI Provider…",
                forms::default_profile_form(store),
            ),
            Action::form(
                "add-profile",
                "Add AI Provider Profile…",
                forms::add_profile_form(store),
            ),
        ],
    }
}

/// Standard profile switching, profile editing, and connection-test actions
/// appended to every AI command's `Ctrl+K` action panel.
#[must_use]
pub fn settings_actions(
    store: &ConfigStore,
    command_key: &str,
    command_title: &str,
) -> Vec<Action> {
    let mut actions = vec![
        Action::form(
            "ai:command-provider",
            format!("Switch {command_title} Provider…"),
            forms::command_override_form(store, command_key, command_title),
        ),
        Action::form(
            "ai:default-provider",
            "Switch Default AI Provider…",
            forms::default_profile_form(store),
        ),
        Action::form(
            "ai:add-profile",
            "Add Provider Profile…",
            forms::add_profile_form(store),
        ),
    ];
    if let Ok(resolved) = store.resolve(command_key) {
        actions.push(Action::form(
            "ai:edit-current",
            format!("Edit “{}”…", resolved.profile_name),
            forms::edit_profile_form(store, &resolved.profile_id),
        ));
    }
    actions.push(Action::provider(ACTION_TEST_CONNECTION, "Test Connection"));
    actions
}

/// Formats provider / model / protocol metadata rows for a resolved config.
#[must_use]
pub fn config_metadata(config: &ResolvedConfig, command_key: &str) -> Vec<(String, String)> {
    let source = if config.overridden {
        format!("{} ({command_key} override)", config.profile_name)
    } else {
        format!("{} (default)", config.profile_name)
    };
    vec![
        ("Provider".to_owned(), source),
        ("Model".to_owned(), config.model.clone()),
        ("Protocol".to_owned(), config.protocol.title().to_owned()),
    ]
}
