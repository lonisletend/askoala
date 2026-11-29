//! Declarative settings forms for plugin-level AI defaults and per-command
//! overrides, reusing Askoala's generic Form protocol.

use std::collections::BTreeMap;

use askoala_core::{
    provider::{ActionOutcome, FormOutcome},
    view::{FieldKind, FieldValue, Form, FormField, FormValues, SelectOption},
};

use crate::config::{
    CommandOverrideConfig, ConfigStore, DEFAULT_TIMEOUT_SECS, Protocol, is_local_gateway,
    validate_gateway_url,
};

pub const PLUGIN_SETTINGS_FORM: &str = "ai:settings:plugin";
pub const COMMAND_SETTINGS_PREFIX: &str = "ai:settings:cmd:";

const INHERIT_VALUE: &str = "inherit";
const SAVED_SECRET_HINT: &str = "Saved — leave empty to keep, type a space to clear";

/// Builds the mandatory plugin-level AI provider configuration form.
#[must_use]
pub fn plugin_settings_form(store: &ConfigStore) -> Form {
    let cfg = store.load().unwrap_or_default();
    let has_key = store.get_api_key(None).ok().flatten().is_some();
    let protocol_options: Vec<SelectOption> = Protocol::ALL
        .iter()
        .map(|protocol| SelectOption {
            value: protocol.id().to_owned(),
            title: protocol.title().to_owned(),
        })
        .collect();
    let selected_protocol = cfg
        .provider
        .protocol
        .unwrap_or(Protocol::OpenAiChat)
        .id()
        .to_owned();
    let timeout = cfg
        .provider
        .timeout_seconds
        .unwrap_or(DEFAULT_TIMEOUT_SECS)
        .to_string();

    Form {
        id: PLUGIN_SETTINGS_FORM.to_owned(),
        title: "AI Provider Settings".to_owned(),
        description: Some(format!(
            "Default AI provider shared by all AI commands. Saved in {}; API key stored in {}.",
            store.path().display(),
            store.secrets().describe()
        )),
        fields: vec![
            FormField {
                id: "protocol".to_owned(),
                label: "Protocol".to_owned(),
                kind: FieldKind::Select {
                    options: protocol_options,
                    value: selected_protocol,
                },
                required: true,
                info: Some("API protocol spoken by your gateway.".to_owned()),
            },
            FormField::text("gateway_url", "Gateway URL", cfg.provider.gateway_url)
                .placeholder("https://api.openai.com/v1")
                .required()
                .info("Base URL including version path (e.g. /v1 or /v1beta)."),
            FormField::text("model", "Model", cfg.provider.model)
                .placeholder("gpt-4o-mini")
                .required()
                .info("Model identifier sent to the gateway."),
            FormField {
                id: "api_key".to_owned(),
                label: "API Key".to_owned(),
                kind: FieldKind::Password {
                    placeholder: if has_key {
                        SAVED_SECRET_HINT.to_owned()
                    } else {
                        "sk-…".to_owned()
                    },
                },
                required: !has_key,
                info: Some(
                    "Required for remote gateways; optional for localhost (Ollama / vLLM)."
                        .to_owned(),
                ),
            },
            FormField::text("timeout_seconds", "Timeout (s)", timeout)
                .placeholder("60")
                .info("Request timeout in seconds (5–300)."),
        ],
        submit_title: "Save".to_owned(),
        destructive: false,
    }
}

/// Builds an optional per-command override form; empty fields inherit plugin defaults.
#[must_use]
pub fn command_settings_form(store: &ConfigStore, command: &str, command_title: &str) -> Form {
    let cfg = store.load().unwrap_or_default();
    let current = cfg.commands.get(command).cloned().unwrap_or_default();
    let has_key = store.get_api_key(Some(command)).ok().flatten().is_some();

    let mut protocol_options = vec![SelectOption {
        value: INHERIT_VALUE.to_owned(),
        title: "Inherit from AI Plugin".to_owned(),
    }];
    protocol_options.extend(Protocol::ALL.iter().map(|protocol| SelectOption {
        value: protocol.id().to_owned(),
        title: protocol.title().to_owned(),
    }));
    let selected_protocol = current
        .protocol
        .map_or_else(|| INHERIT_VALUE.to_owned(), |p| p.id().to_owned());

    Form {
        id: format!("{COMMAND_SETTINGS_PREFIX}{command}"),
        title: format!("{command_title} Model Override"),
        description: Some(
            "Optional per-command override. Leave any field empty to inherit the plugin default."
                .to_owned(),
        ),
        fields: vec![
            FormField {
                id: "protocol".to_owned(),
                label: "Protocol".to_owned(),
                kind: FieldKind::Select {
                    options: protocol_options,
                    value: selected_protocol,
                },
                required: false,
                info: None,
            },
            FormField::text("gateway_url", "Gateway URL", current.gateway_url)
                .placeholder("Inherit from AI Plugin")
                .info("Leave empty to use the plugin default gateway."),
            FormField::text("model", "Model", current.model)
                .placeholder("Inherit from AI Plugin")
                .info("Leave empty to use the plugin default model."),
            FormField {
                id: "api_key".to_owned(),
                label: "API Key".to_owned(),
                kind: FieldKind::Password {
                    placeholder: if has_key {
                        SAVED_SECRET_HINT.to_owned()
                    } else {
                        "Inherit from AI Plugin".to_owned()
                    },
                },
                required: false,
                info: Some("Only needed if this command uses a different key.".to_owned()),
            },
            FormField::text(
                "temperature",
                "Temperature",
                current
                    .temperature
                    .map(|t| format!("{t}"))
                    .unwrap_or_default(),
            )
            .placeholder("Default")
            .info("Optional sampling temperature (0.0–2.0)."),
            FormField::text(
                "max_tokens",
                "Max Tokens",
                current
                    .max_tokens
                    .map(|n| n.to_string())
                    .unwrap_or_default(),
            )
            .placeholder("Default")
            .info("Optional maximum output tokens (64–65536)."),
        ],
        submit_title: "Save".to_owned(),
        destructive: false,
    }
}

/// Validates and persists either the plugin settings form or a command override form.
#[must_use]
pub fn submit_settings_form(
    store: &ConfigStore,
    form_id: &str,
    values: &FormValues,
) -> Option<FormOutcome> {
    if form_id == PLUGIN_SETTINGS_FORM {
        return Some(submit_plugin_form(store, values));
    }
    if let Some(command) = form_id.strip_prefix(COMMAND_SETTINGS_PREFIX) {
        return Some(submit_command_form(store, command, values));
    }
    None
}

fn submit_plugin_form(store: &ConfigStore, values: &FormValues) -> FormOutcome {
    let mut errors = BTreeMap::new();
    let protocol_str = field_text(values, "protocol");
    let protocol = Protocol::parse(&protocol_str);
    if protocol.is_none() {
        errors.insert(
            "protocol".to_owned(),
            "Choose a supported protocol".to_owned(),
        );
    }
    let gateway_url = field_text(values, "gateway_url");
    if gateway_url.is_empty() {
        errors.insert(
            "gateway_url".to_owned(),
            "Gateway URL is required".to_owned(),
        );
    } else if let Err(message) = validate_gateway_url(&gateway_url) {
        errors.insert("gateway_url".to_owned(), message);
    }
    let model = field_text(values, "model");
    if model.is_empty() {
        errors.insert("model".to_owned(), "Model is required".to_owned());
    }
    let timeout_text = field_text(values, "timeout_seconds");
    let timeout_seconds = if timeout_text.is_empty() {
        Some(DEFAULT_TIMEOUT_SECS)
    } else {
        match timeout_text.parse::<u64>() {
            Ok(secs) if (5..=300).contains(&secs) => Some(secs),
            _ => {
                errors.insert(
                    "timeout_seconds".to_owned(),
                    "Enter a timeout between 5 and 300 seconds".to_owned(),
                );
                None
            }
        }
    };

    let raw_key = raw_field_text(values, "api_key");
    let has_existing_key = store.get_api_key(None).ok().flatten().is_some();
    let clearing_key = !raw_key.is_empty() && raw_key.trim().is_empty();
    let new_key = if clearing_key {
        Some(None)
    } else if !raw_key.is_empty() {
        Some(Some(raw_key.trim().to_owned()))
    } else {
        None
    };
    let effective_has_key = match &new_key {
        Some(Some(_)) => true,
        Some(None) => false,
        None => has_existing_key,
    };
    if !effective_has_key && !is_local_gateway(&gateway_url) {
        errors.insert(
            "api_key".to_owned(),
            "API Key is required for remote gateways".to_owned(),
        );
    }

    if !errors.is_empty() {
        return FormOutcome {
            outcome: ActionOutcome::KeepOpen,
            errors,
        };
    }

    let mut config = store.load().unwrap_or_default();
    config.provider.protocol = protocol;
    config.provider.gateway_url = gateway_url;
    config.provider.model = model;
    config.provider.timeout_seconds = timeout_seconds;

    if let Some(update) = new_key
        && let Err(error) = store.set_api_key(None, update.as_deref())
    {
        return FormOutcome::error("api_key", error);
    }
    if let Err(error) = store.save(&config) {
        return FormOutcome::error("", error);
    }
    FormOutcome::done(ActionOutcome::Refresh)
}

fn submit_command_form(store: &ConfigStore, command: &str, values: &FormValues) -> FormOutcome {
    let mut errors = BTreeMap::new();
    let protocol_str = field_text(values, "protocol");
    let protocol = if protocol_str.is_empty() || protocol_str == INHERIT_VALUE {
        None
    } else if let Some(p) = Protocol::parse(&protocol_str) {
        Some(p)
    } else {
        errors.insert(
            "protocol".to_owned(),
            "Choose a supported protocol".to_owned(),
        );
        None
    };
    let gateway_url = field_text(values, "gateway_url");
    if !gateway_url.is_empty()
        && let Err(message) = validate_gateway_url(&gateway_url)
    {
        errors.insert("gateway_url".to_owned(), message);
    }
    let model = field_text(values, "model");
    let temp_text = field_text(values, "temperature");
    let temperature = if temp_text.is_empty() {
        None
    } else {
        match temp_text.parse::<f32>() {
            Ok(value) if value.is_finite() && (0.0..=2.0).contains(&value) => Some(value),
            _ => {
                errors.insert(
                    "temperature".to_owned(),
                    "Enter a number between 0.0 and 2.0".to_owned(),
                );
                None
            }
        }
    };
    let max_text = field_text(values, "max_tokens");
    let max_tokens = if max_text.is_empty() {
        None
    } else {
        match max_text.parse::<u32>() {
            Ok(value) if (64..=65_536).contains(&value) => Some(value),
            _ => {
                errors.insert(
                    "max_tokens".to_owned(),
                    "Enter an integer between 64 and 65536".to_owned(),
                );
                None
            }
        }
    };

    if !errors.is_empty() {
        return FormOutcome {
            outcome: ActionOutcome::KeepOpen,
            errors,
        };
    }

    let raw_key = raw_field_text(values, "api_key");
    if !raw_key.is_empty() {
        let update = (!raw_key.trim().is_empty()).then_some(raw_key.trim());
        if let Err(error) = store.set_api_key(Some(command), update) {
            return FormOutcome::error("api_key", error);
        }
    }

    let mut config = store.load().unwrap_or_default();
    let entry = CommandOverrideConfig {
        protocol,
        gateway_url,
        model,
        temperature,
        max_tokens,
    };
    if entry.is_empty() {
        config.commands.remove(command);
    } else {
        config.commands.insert(command.to_owned(), entry);
    }
    if let Err(error) = store.save(&config) {
        return FormOutcome::error("", error);
    }
    FormOutcome::done(ActionOutcome::Refresh)
}

fn field_text(values: &FormValues, id: &str) -> String {
    raw_field_text(values, id).trim().to_owned()
}

fn raw_field_text(values: &FormValues, id: &str) -> String {
    values
        .get(id)
        .map(FieldValue::as_text)
        .unwrap_or_default()
        .to_owned()
}
