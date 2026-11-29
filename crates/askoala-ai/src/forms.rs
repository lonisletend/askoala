//! Forms for adding/editing named AI provider profiles (with dedicated Test and
//! Save buttons), selecting the mandatory plugin-level default profile, and
//! choosing a command-level profile override strictly from plugin-configured
//! profiles.

use std::collections::BTreeMap;

use askoala_core::{
    provider::{ActionOutcome, FormOutcome},
    view::{FieldKind, FieldValue, Form, FormField, FormValues, SelectOption},
};

use crate::{
    client,
    config::{
        AiConfigFile, ConfigStore, DEFAULT_TIMEOUT_SECS, Protocol, ProviderProfile, ResolvedConfig,
        is_local_gateway, validate_gateway_url,
    },
};

pub const FORM_PROFILE_ADD: &str = "ai:profile:add";
pub const FORM_PROFILE_EDIT_PREFIX: &str = "ai:profile:edit:";
pub const FORM_PROFILE_TEST_ADD: &str = "ai:profile:test:new";
pub const FORM_PROFILE_TEST_EDIT_PREFIX: &str = "ai:profile:test:";
pub const FORM_SELECT_DEFAULT: &str = "ai:default-profile";
pub const FORM_COMMAND_PREFIX: &str = "ai:command:";
const INHERIT_VALUE: &str = "__inherit__";

/// Outcome of submitting an AI form plus an optional human-readable notice.
pub struct SubmitResult {
    pub outcome: FormOutcome,
    pub notice: Option<String>,
}

fn protocol_options() -> Vec<SelectOption> {
    Protocol::ALL
        .iter()
        .map(|protocol| SelectOption {
            value: protocol.id().to_owned(),
            title: protocol.title().to_owned(),
        })
        .collect()
}

fn profile_options(store: &ConfigStore, include_inherit: bool) -> Vec<SelectOption> {
    let file = store.load().unwrap_or_default();
    let default_name = file
        .default_profile()
        .map_or("None", |profile| profile.name.as_str());
    let mut options = Vec::new();
    if include_inherit {
        options.push(SelectOption {
            value: INHERIT_VALUE.to_owned(),
            title: format!("Use Plugin Default ({default_name})"),
        });
    }
    for profile in &file.profiles {
        options.push(SelectOption {
            value: profile.id.clone(),
            title: format!("{} ({})", profile.name, profile.model),
        });
    }
    options
}

/// Form for adding a new named AI provider profile.
#[must_use]
pub fn add_profile_form(store: &ConfigStore) -> Form {
    profile_form(store, None)
}

/// Form for editing an existing named AI provider profile.
#[must_use]
pub fn edit_profile_form(store: &ConfigStore, profile_id: &str) -> Form {
    profile_form(store, Some(profile_id))
}

fn profile_form(store: &ConfigStore, edit_id: Option<&str>) -> Form {
    let file = store.load().unwrap_or_default();
    let existing = edit_id.and_then(|id| file.find_profile(id));
    let protocol_value = existing
        .map_or(Protocol::OpenAiChat, |p| p.protocol)
        .id()
        .to_owned();
    let has_secret = edit_id
        .and_then(|id| store.get_profile_api_key(id).ok().flatten())
        .is_some();
    let (id, test_id, title) = if let Some(profile) = existing {
        (
            format!("{FORM_PROFILE_EDIT_PREFIX}{}", profile.id),
            format!("{FORM_PROFILE_TEST_EDIT_PREFIX}{}", profile.id),
            format!("Edit Provider · {}", profile.name),
        )
    } else {
        (
            FORM_PROFILE_ADD.to_owned(),
            FORM_PROFILE_TEST_ADD.to_owned(),
            "Add AI Provider Profile".to_owned(),
        )
    };

    Form {
        id,
        title,
        description: Some(
            "Configure a reusable named AI provider. Click Test to verify connectivity before \
             saving, then click Save."
                .to_owned(),
        ),
        fields: vec![
            FormField::text(
                "name",
                "Profile Name",
                existing.map_or_else(String::new, |p| p.name.clone()),
            )
            .placeholder("DeepSeek Flash / Claude Sonnet / Ollama Local")
            .required(),
            FormField {
                id: "protocol".to_owned(),
                label: "Protocol".to_owned(),
                kind: FieldKind::Select {
                    options: protocol_options(),
                    value: protocol_value,
                },
                required: true,
                info: Some("Use ← / → or click to choose API protocol.".to_owned()),
            },
            FormField::text(
                "gateway_url",
                "Gateway URL",
                existing.map_or_else(String::new, |p| p.gateway_url.clone()),
            )
            .placeholder(Protocol::OpenAiChat.example_gateway())
            .required()
            .info("Base URL (bare domain auto-appends /v1 or /v1beta)."),
            FormField::text(
                "model",
                "Model",
                existing.map_or_else(String::new, |p| p.model.clone()),
            )
            .placeholder("gpt-4o-mini / claude-sonnet-4-20250514 / gemini-2.5-flash")
            .required(),
            FormField {
                id: "api_key".to_owned(),
                label: "API Key".to_owned(),
                kind: FieldKind::Password {
                    placeholder: if has_secret {
                        "Saved — leave empty to keep, or enter new key".to_owned()
                    } else {
                        "sk-… (optional for localhost)".to_owned()
                    },
                },
                required: false,
                info: Some(format!(
                    "Stored securely in {}.",
                    store.secrets().describe()
                )),
            },
            FormField::text(
                "timeout_seconds",
                "Timeout (sec)",
                existing
                    .map_or(DEFAULT_TIMEOUT_SECS, |p| p.timeout_seconds)
                    .to_string(),
            )
            .placeholder("60")
            .info("5–300 seconds."),
        ],
        submit_title: "Save".to_owned(),
        destructive: false,
        secondary_title: Some("Test".to_owned()),
        secondary_id: Some(test_id),
    }
}

/// Form for switching the mandatory plugin-level default provider profile.
#[must_use]
pub fn default_profile_form(store: &ConfigStore) -> Form {
    let file = store.load().unwrap_or_default();
    let options = profile_options(store, false);
    let current = file
        .default_profile()
        .map(|p| p.id.clone())
        .or_else(|| file.profiles.first().map(|p| p.id.clone()))
        .unwrap_or_default();

    Form {
        id: FORM_SELECT_DEFAULT.to_owned(),
        title: "Select Default AI Provider".to_owned(),
        description: Some(
            "Every AI command uses this plugin-level default profile unless overridden.".to_owned(),
        ),
        fields: vec![FormField {
            id: "profile".to_owned(),
            label: "Default Profile".to_owned(),
            kind: FieldKind::Select {
                options,
                value: current,
            },
            required: true,
            info: Some("Use ← / → to switch among configured provider profiles.".to_owned()),
        }],
        submit_title: "Set Default".to_owned(),
        destructive: false,
        ..Form::default()
    }
}

/// Form for choosing a command-level profile override strictly from the
/// plugin-level configured profiles, plus optional temperature / `max_tokens`.
#[must_use]
pub fn command_override_form(store: &ConfigStore, command: &str, command_title: &str) -> Form {
    let file = store.load().unwrap_or_default();
    let current = file.commands.get(command).cloned().unwrap_or_default();
    let options = profile_options(store, true);
    let selected = current
        .profile
        .filter(|id| file.find_profile(id).is_some())
        .unwrap_or_else(|| INHERIT_VALUE.to_owned());

    Form {
        id: format!("{FORM_COMMAND_PREFIX}{command}"),
        title: format!("{command_title} Provider"),
        description: Some(
            "Pick any provider profile configured in AI Providers, or inherit the plugin default."
                .to_owned(),
        ),
        fields: vec![
            FormField {
                id: "profile".to_owned(),
                label: "Provider Profile".to_owned(),
                kind: FieldKind::Select {
                    options,
                    value: selected,
                },
                required: false,
                info: Some("Use ← / → to switch quickly between saved profiles.".to_owned()),
            },
            FormField::text(
                "temperature",
                "Temperature",
                current
                    .temperature
                    .map_or_else(String::new, |t| format!("{t}")),
            )
            .placeholder("Optional (0.0 – 2.0)"),
            FormField::text(
                "max_tokens",
                "Max Tokens",
                current
                    .max_tokens
                    .map_or_else(String::new, |n| n.to_string()),
            )
            .placeholder("Optional (e.g. 2048)"),
        ],
        submit_title: "Apply".to_owned(),
        destructive: false,
        ..Form::default()
    }
}

/// Handles submission of any AI configuration form; returns `None` if `form_id`
/// does not belong to the AI plugin.
#[must_use]
pub fn submit_form(
    store: &ConfigStore,
    form_id: &str,
    values: &FormValues,
) -> Option<SubmitResult> {
    if form_id == FORM_PROFILE_TEST_ADD {
        return Some(test_profile_form(store, None, values));
    }
    if let Some(profile_id) = form_id.strip_prefix(FORM_PROFILE_TEST_EDIT_PREFIX) {
        return Some(test_profile_form(store, Some(profile_id), values));
    }
    if form_id == FORM_PROFILE_ADD {
        return Some(save_profile_form(store, None, values));
    }
    if let Some(profile_id) = form_id.strip_prefix(FORM_PROFILE_EDIT_PREFIX) {
        return Some(save_profile_form(store, Some(profile_id), values));
    }
    if form_id == FORM_SELECT_DEFAULT {
        return Some(submit_default_profile_form(store, values));
    }
    if let Some(command) = form_id.strip_prefix(FORM_COMMAND_PREFIX) {
        return Some(submit_command_override_form(store, command, values));
    }
    None
}

fn field_text(values: &FormValues, key: &str) -> String {
    values
        .get(key)
        .map(FieldValue::as_text)
        .unwrap_or_default()
        .trim()
        .to_owned()
}

struct ParsedProfileForm {
    profile: ProviderProfile,
    api_key: Option<String>,
}

fn parse_profile_form(
    store: &ConfigStore,
    config: &AiConfigFile,
    edit_id: Option<&str>,
    values: &FormValues,
) -> Result<ParsedProfileForm, BTreeMap<String, String>> {
    let mut errors = BTreeMap::new();

    let name = field_text(values, "name");
    if name.is_empty() {
        errors.insert("name".to_owned(), "Profile name is required".to_owned());
    } else if config
        .profiles
        .iter()
        .any(|p| p.name.eq_ignore_ascii_case(&name) && Some(p.id.as_str()) != edit_id)
    {
        errors.insert(
            "name".to_owned(),
            format!("A profile named “{name}” already exists"),
        );
    }

    let protocol = Protocol::parse(&field_text(values, "protocol"));
    if protocol.is_none() {
        errors.insert(
            "protocol".to_owned(),
            "Choose a supported protocol".to_owned(),
        );
    }

    let gateway_url = field_text(values, "gateway_url");
    if let Err(message) = validate_gateway_url(&gateway_url) {
        errors.insert("gateway_url".to_owned(), message);
    }

    let model = field_text(values, "model");
    if model.is_empty() {
        errors.insert("model".to_owned(), "Model name is required".to_owned());
    }

    let timeout_text = field_text(values, "timeout_seconds");
    let timeout_seconds = if timeout_text.is_empty() {
        DEFAULT_TIMEOUT_SECS
    } else {
        match timeout_text.parse::<u64>() {
            Ok(secs) if (5..=300).contains(&secs) => secs,
            _ => {
                errors.insert(
                    "timeout_seconds".to_owned(),
                    "Enter an integer between 5 and 300".to_owned(),
                );
                DEFAULT_TIMEOUT_SECS
            }
        }
    };

    let raw_key = values
        .get("api_key")
        .map(FieldValue::as_text)
        .unwrap_or_default();
    let entered_key = raw_key.trim();
    let existing_key = edit_id.and_then(|id| store.get_profile_api_key(id).ok().flatten());
    let api_key = if !entered_key.is_empty() {
        Some(entered_key.to_owned())
    } else if raw_key.is_empty() {
        existing_key
    } else {
        None
    };

    if api_key.is_none() && !is_local_gateway(&gateway_url) {
        errors.insert(
            "api_key".to_owned(),
            "API Key is required for remote gateways".to_owned(),
        );
    }

    if !errors.is_empty() {
        return Err(errors);
    }

    let id = edit_id.map_or_else(|| config.unique_id(&name), str::to_owned);
    Ok(ParsedProfileForm {
        profile: ProviderProfile {
            id,
            name,
            protocol: protocol.unwrap_or(Protocol::OpenAiChat),
            gateway_url,
            model,
            timeout_seconds,
        },
        api_key,
    })
}

fn test_profile_form(
    store: &ConfigStore,
    edit_id: Option<&str>,
    values: &FormValues,
) -> SubmitResult {
    let config = match store.load() {
        Ok(config) => config,
        Err(error) => {
            return SubmitResult {
                outcome: FormOutcome::error("", error),
                notice: None,
            };
        }
    };
    let parsed = match parse_profile_form(store, &config, edit_id, values) {
        Ok(parsed) => parsed,
        Err(errors) => {
            return SubmitResult {
                outcome: FormOutcome {
                    outcome: ActionOutcome::KeepOpen,
                    errors,
                    notice: None,
                },
                notice: None,
            };
        }
    };

    let candidate = ResolvedConfig {
        profile_id: parsed.profile.id,
        profile_name: parsed.profile.name,
        protocol: parsed.profile.protocol,
        gateway_url: parsed.profile.gateway_url,
        model: parsed.profile.model.clone(),
        api_key: parsed.api_key,
        timeout_seconds: parsed.profile.timeout_seconds,
        temperature: None,
        max_tokens: None,
        overridden: false,
    };
    let outcome = match client::test_connection(&candidate) {
        Ok(reply) if !reply.is_empty() => {
            FormOutcome::notice(format!("Connected ({}): {reply}", parsed.profile.model))
        }
        Ok(_) => FormOutcome::notice(format!("Connected ({})", parsed.profile.model)),
        Err(error) => FormOutcome::error("", format!("Test failed: {error}")),
    };
    SubmitResult {
        outcome,
        notice: None,
    }
}

fn save_profile_form(
    store: &ConfigStore,
    edit_id: Option<&str>,
    values: &FormValues,
) -> SubmitResult {
    let mut config = match store.load() {
        Ok(config) => config,
        Err(error) => {
            return SubmitResult {
                outcome: FormOutcome::error("", error),
                notice: None,
            };
        }
    };
    let parsed = match parse_profile_form(store, &config, edit_id, values) {
        Ok(parsed) => parsed,
        Err(errors) => {
            return SubmitResult {
                outcome: FormOutcome {
                    outcome: ActionOutcome::KeepOpen,
                    errors,
                    notice: None,
                },
                notice: None,
            };
        }
    };

    let profile_id = parsed.profile.id.clone();
    let name = parsed.profile.name.clone();
    if let Some(slot) = config.profiles.iter_mut().find(|p| p.id == profile_id) {
        *slot = parsed.profile;
    } else {
        config.profiles.push(parsed.profile);
    }
    if config.default_profile().is_none() {
        config.default_profile = Some(profile_id.clone());
    }

    if let Err(error) = store.set_profile_api_key(&profile_id, parsed.api_key.as_deref()) {
        return SubmitResult {
            outcome: FormOutcome::error("api_key", error),
            notice: None,
        };
    }
    if let Err(error) = store.save(&config) {
        return SubmitResult {
            outcome: FormOutcome::error("", error),
            notice: None,
        };
    }

    SubmitResult {
        outcome: FormOutcome::done(ActionOutcome::Refresh),
        notice: Some(format!("Saved provider profile “{name}”")),
    }
}

fn submit_default_profile_form(store: &ConfigStore, values: &FormValues) -> SubmitResult {
    let profile_id = field_text(values, "profile");
    if profile_id.is_empty() {
        return SubmitResult {
            outcome: FormOutcome::error("profile", "Select a default provider profile"),
            notice: None,
        };
    }
    match store.set_default_profile(&profile_id) {
        Ok(name) => SubmitResult {
            outcome: FormOutcome::done(ActionOutcome::Refresh),
            notice: Some(format!("Default AI provider set to “{name}”")),
        },
        Err(error) => SubmitResult {
            outcome: FormOutcome::error("profile", error),
            notice: None,
        },
    }
}

fn submit_command_override_form(
    store: &ConfigStore,
    command: &str,
    values: &FormValues,
) -> SubmitResult {
    let mut errors = BTreeMap::new();
    let mut config = match store.load() {
        Ok(config) => config,
        Err(error) => {
            return SubmitResult {
                outcome: FormOutcome::error("", error),
                notice: None,
            };
        }
    };

    let selected = field_text(values, "profile");
    let profile_id = if selected.is_empty() || selected == INHERIT_VALUE {
        None
    } else if config.find_profile(&selected).is_some() {
        Some(selected)
    } else {
        errors.insert(
            "profile".to_owned(),
            "Choose one of the plugin-configured provider profiles".to_owned(),
        );
        None
    };

    let temp_text = field_text(values, "temperature");
    let temperature = if temp_text.is_empty() {
        None
    } else {
        match temp_text.parse::<f32>() {
            Ok(t) if (0.0..=2.0).contains(&t) => Some(t),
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
            Ok(n) if n > 0 => Some(n),
            _ => {
                errors.insert(
                    "max_tokens".to_owned(),
                    "Enter a positive integer".to_owned(),
                );
                None
            }
        }
    };

    if !errors.is_empty() {
        return SubmitResult {
            outcome: FormOutcome {
                outcome: ActionOutcome::KeepOpen,
                errors,
                notice: None,
            },
            notice: None,
        };
    }

    let profile_name = profile_id
        .as_deref()
        .and_then(|id| config.find_profile(id))
        .map(|p| p.name.clone());

    let entry = config.commands.entry(command.to_owned()).or_default();
    entry.profile = profile_id;
    entry.temperature = temperature;
    entry.max_tokens = max_tokens;

    if let Err(error) = store.save(&config) {
        return SubmitResult {
            outcome: FormOutcome::error("", error),
            notice: None,
        };
    }

    let notice = match profile_name {
        Some(name) => format!("Switched to “{name}”"),
        None => "Switched back to plugin default provider".to_owned(),
    };
    SubmitResult {
        outcome: FormOutcome::done(ActionOutcome::Refresh),
        notice: Some(notice),
    }
}
