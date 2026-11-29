//! `ai.providers` command: manage named plugin-level AI provider profiles,
//! test connectivity, select the mandatory plugin default, and quickly assign
//! profiles to AI commands.

use std::sync::Mutex;

use askoala_core::{
    provider::{ActionOutcome, ArgumentMode, CommandInfo, FormOutcome, Provider, QueryContext},
    view::{Action, Detail, FormValues, Icon, ListItem, ListView, Status, View},
};

use crate::{
    client,
    commands::{chat, translate},
    config::{AiConfigFile, ConfigStore, ProviderProfile, is_local_gateway},
    forms,
};

pub const COMMAND_ID: &str = "ai.providers";
const ITEM_ADD: &str = "ai:add-profile";
const ITEM_PROFILE_PREFIX: &str = "ai:profile:";

pub struct AiProviders {
    store: ConfigStore,
    notice: Mutex<Option<String>>,
}

impl AiProviders {
    #[must_use]
    pub fn new(store: ConfigStore) -> Self {
        Self {
            store,
            notice: Mutex::new(None),
        }
    }

    fn set_notice(&self, message: impl Into<String>) {
        if let Ok(mut guard) = self.notice.lock() {
            *guard = Some(message.into());
        }
    }

    fn take_notice(&self) -> Option<String> {
        self.notice.lock().ok().and_then(|mut guard| guard.take())
    }

    fn profile_item(&self, profile: &ProviderProfile, config: &AiConfigFile) -> ListItem {
        let is_default = config.default_profile.as_deref() == Some(profile.id.as_str());
        let chat_assigned = config
            .commands
            .get(chat::CONFIG_KEY)
            .and_then(|c| c.profile.as_deref())
            == Some(profile.id.as_str());
        let translate_assigned = config
            .commands
            .get(translate::CONFIG_KEY)
            .and_then(|c| c.profile.as_deref())
            == Some(profile.id.as_str());

        let mut accessories = Vec::new();
        if is_default {
            accessories.push("Default".to_owned());
        }
        if chat_assigned {
            accessories.push("Chat".to_owned());
        }
        if translate_assigned {
            accessories.push("Translate".to_owned());
        }

        let has_key = self
            .store
            .get_profile_api_key(&profile.id)
            .ok()
            .flatten()
            .is_some();
        let key_status = if has_key {
            format!("Saved ({})", self.store.secrets().describe())
        } else if is_local_gateway(&profile.gateway_url) {
            "Not needed (local gateway)".to_owned()
        } else {
            "Missing".to_owned()
        };

        let mut used_by = Vec::new();
        if is_default {
            used_by.push("Plugin Default");
        }
        if chat_assigned {
            used_by.push("AI Chat");
        }
        if translate_assigned {
            used_by.push("AI Translate");
        }
        let used_label = if used_by.is_empty() {
            "Available for switching".to_owned()
        } else {
            used_by.join(", ")
        };

        let edit_form = forms::edit_profile_form(&self.store, &profile.id);
        let add_form = forms::add_profile_form(&self.store);

        let mut actions = Vec::new();
        if !is_default {
            actions.push(Action::provider("set-default", "Set as Plugin Default"));
        }
        actions.push(Action::form("edit", "Edit & Test…", edit_form));
        actions.push(Action::provider("test", "Test Connection"));
        actions.push(Action::provider("use-chat", "Use for AI Chat"));
        actions.push(Action::provider("use-translate", "Use for AI Translate"));
        actions.push(Action::form("add", "Add Provider Profile…", add_form));
        actions.push(Action::provider("delete", "Delete Profile"));

        ListItem {
            id: format!("{ITEM_PROFILE_PREFIX}{}", profile.id),
            title: profile.name.clone(),
            subtitle: Some(format!("{} · {}", profile.protocol.title(), profile.model)),
            icon: Some(Icon::Glyph(if is_default { "★" } else { "✦" }.to_owned())),
            accessories,
            detail: Some(Detail {
                image: None,
                body: format!(
                    "### {}\n\n- **Protocol:** {}\n- **Gateway:** `{}`\n- **Model:** `{}`",
                    profile.name,
                    profile.protocol.title(),
                    profile.gateway_url,
                    profile.model
                ),
                metadata: vec![
                    ("Status".to_owned(), used_label),
                    (
                        "Timeout".to_owned(),
                        format!("{}s", profile.timeout_seconds),
                    ),
                    ("API Key".to_owned(), key_status),
                ],
            }),
            actions,
        }
    }

    fn add_item(&self, profile_count: usize) -> ListItem {
        ListItem {
            id: ITEM_ADD.to_owned(),
            title: "Add Provider Profile…".to_owned(),
            subtitle: Some(if profile_count == 0 {
                "Create your first named AI provider profile".to_owned()
            } else {
                format!("{profile_count} profile(s) configured — add another to switch quickly")
            }),
            icon: Some(Icon::Glyph("+".to_owned())),
            accessories: vec!["New".to_owned()],
            detail: Some(Detail {
                image: None,
                body: "Add a named AI provider profile (OpenAI Chat, OpenAI Responses, Anthropic \
                       Messages, or Google Gemini). Profiles can be tested before saving and \
                       selected as the plugin default or per-command override."
                    .to_owned(),
                metadata: vec![
                    (
                        "Config File".to_owned(),
                        self.store.path().display().to_string(),
                    ),
                    ("API Keys".to_owned(), self.store.secrets().describe()),
                ],
            }),
            actions: vec![Action::form(
                "add",
                "Add Provider Profile…",
                forms::add_profile_form(&self.store),
            )],
        }
    }
}

impl Provider for AiProviders {
    fn info(&self) -> CommandInfo {
        CommandInfo {
            id: COMMAND_ID.to_owned(),
            name: "AI Providers".to_owned(),
            description: "Manage named AI provider profiles and switch defaults".to_owned(),
            aliases: vec!["ai-config".to_owned(), "aip".to_owned()],
            argument_mode: ArgumentMode::Optional,
            icon: Some(Icon::Glyph("✦".to_owned())),
        }
    }

    fn query(&self, query: &str, cx: &QueryContext) {
        let filter = query.trim().to_lowercase();
        let config = match self.store.load() {
            Ok(config) => config,
            Err(error) => {
                cx.send(
                    Some(View::List(ListView {
                        items: vec![ListItem {
                            id: "ai:error".to_owned(),
                            title: format!("Failed to read ai.toml: {error}"),
                            icon: Some(Icon::Glyph("!".to_owned())),
                            ..ListItem::default()
                        }],
                        empty_text: None,
                        show_detail: false,
                    })),
                    Status::Error(error),
                );
                return;
            }
        };

        let mut items = Vec::new();
        if let Some(notice) = self.take_notice() {
            items.push(ListItem {
                id: "ai:notice".to_owned(),
                title: notice,
                icon: Some(Icon::Glyph("✓".to_owned())),
                ..ListItem::default()
            });
        }

        let mut rows: Vec<ListItem> = config
            .profiles
            .iter()
            .map(|profile| self.profile_item(profile, &config))
            .collect();
        rows.push(self.add_item(config.profiles.len()));

        items.extend(rows.into_iter().filter(|item| {
            filter.is_empty()
                || item.title.to_lowercase().contains(&filter)
                || item
                    .subtitle
                    .as_deref()
                    .is_some_and(|sub| sub.to_lowercase().contains(&filter))
        }));

        cx.send(
            Some(View::List(ListView {
                items,
                empty_text: Some(format!("No provider matches “{}”", query.trim())),
                show_detail: true,
            })),
            Status::Ready,
        );
    }

    fn invoke(&self, item_id: &str, action_id: &str) -> ActionOutcome {
        let Some(profile_id) = item_id.strip_prefix(ITEM_PROFILE_PREFIX) else {
            return ActionOutcome::KeepOpen;
        };
        let message = match action_id {
            "set-default" => match self.store.set_default_profile(profile_id) {
                Ok(name) => format!("Default AI provider set to “{name}”"),
                Err(error) => format!("Failed: {error}"),
            },
            "test" => match self.store.resolve_profile(profile_id).and_then(|cfg| {
                client::test_connection(&cfg).map(|reply| (cfg.profile_name, reply))
            }) {
                Ok((name, reply)) => format!("Connected to “{name}”: {reply}"),
                Err(error) => format!("Test failed: {error}"),
            },
            "use-chat" => match self
                .store
                .set_command_profile(chat::CONFIG_KEY, Some(profile_id))
            {
                Ok(Some(name)) => format!("AI Chat now uses “{name}”"),
                Ok(None) => "AI Chat reset to default".to_owned(),
                Err(error) => format!("Failed: {error}"),
            },
            "use-translate" => match self
                .store
                .set_command_profile(translate::CONFIG_KEY, Some(profile_id))
            {
                Ok(Some(name)) => format!("AI Translate now uses “{name}”"),
                Ok(None) => "AI Translate reset to default".to_owned(),
                Err(error) => format!("Failed: {error}"),
            },
            "delete" => match self.store.delete_profile(profile_id) {
                Ok(name) => format!("Deleted provider profile “{name}”"),
                Err(error) => format!("Failed: {error}"),
            },
            _ => return ActionOutcome::KeepOpen,
        };
        self.set_notice(message);
        ActionOutcome::Refresh
    }

    fn submit(&self, form_id: &str, values: &FormValues) -> FormOutcome {
        if let Some(result) = forms::submit_form(&self.store, form_id, values) {
            if let Some(notice) = result.notice {
                self.set_notice(notice);
            }
            return result.outcome;
        }
        FormOutcome::error("", "Unknown form")
    }
}
