//! Host capability services (`ai` and `clipboard`) exposed to external
//! third-party plugins through `host/call`.

use std::sync::{Arc, atomic::AtomicBool};

use askoala_ai::{
    ConfigStore, TextPaster,
    client::{self, LlmRequest, Message, Role, StreamEvent},
};
use askoala_platform_linux::{GnomeExtension, SELECTION_CAPABILITY};
use askoala_plugin_runtime::HostServices;
use askoala_protocol::{
    manifest::capability,
    message::{RpcError, error_code},
};
use serde_json::{Value, json};

pub(crate) struct AppHostServices {
    ai_store: ConfigStore,
    paster: Arc<dyn TextPaster>,
}

impl std::fmt::Debug for AppHostServices {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AppHostServices")
            .field("ai_config", &self.ai_store.path())
            .finish_non_exhaustive()
    }
}

impl AppHostServices {
    pub(crate) fn new(ai_store: ConfigStore, paster: Arc<dyn TextPaster>) -> Self {
        Self { ai_store, paster }
    }

    fn call_ai(&self, method: &str, params: &Value) -> Result<Value, RpcError> {
        match method {
            "profiles" => self.ai_profiles(),
            "complete" => self.ai_complete(params),
            other => Err(RpcError::new(
                error_code::METHOD_NOT_FOUND,
                format!("ai capability has no method {other}"),
            )),
        }
    }

    fn ai_profiles(&self) -> Result<Value, RpcError> {
        let config = self
            .ai_store
            .load()
            .map_err(|error| RpcError::new(error_code::INTERNAL_ERROR, error))?;
        let profiles: Vec<Value> = config
            .profiles
            .iter()
            .map(|profile| {
                json!({
                    "id": profile.id,
                    "name": profile.name,
                    "protocol": profile.protocol.id(),
                    "model": profile.model,
                })
            })
            .collect();
        Ok(json!({
            "default_profile": config.default_profile,
            "profiles": profiles,
        }))
    }

    fn ai_complete(&self, params: &Value) -> Result<Value, RpcError> {
        let profile_id = params
            .get("profile")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|id| !id.is_empty());
        let resolved = if let Some(id) = profile_id {
            self.ai_store.resolve_profile(id)
        } else {
            let file = self
                .ai_store
                .load()
                .map_err(|error| RpcError::new(error_code::INTERNAL_ERROR, error))?;
            let default_id = file
                .default_profile()
                .map(|p| p.id.clone())
                .ok_or_else(|| {
                    RpcError::new(
                        error_code::UNAVAILABLE,
                        "No default AI provider profile configured in Askoala",
                    )
                })?;
            self.ai_store.resolve_profile(&default_id)
        }
        .map_err(|error| RpcError::new(error_code::UNAVAILABLE, error))?;

        let messages = parse_ai_messages(params)?;

        let system = params
            .get("system")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        #[allow(
            clippy::cast_possible_truncation,
            reason = "temperature is a small 0.0..=2.0 float"
        )]
        let temperature = params
            .get("temperature")
            .and_then(Value::as_f64)
            .map(|t| t as f32);
        let max_tokens = params
            .get("max_tokens")
            .and_then(Value::as_u64)
            .and_then(|n| u32::try_from(n).ok());

        let request = LlmRequest {
            system,
            messages,
            temperature,
            max_tokens,
        };
        let cancel = AtomicBool::new(false);
        let mut text = String::new();
        let mut failure = None;
        client::stream(&resolved, &request, &cancel, |event| match event {
            StreamEvent::Delta(delta) => text.push_str(&delta),
            StreamEvent::Done => {}
            StreamEvent::Error(error) => failure = Some(error),
        });
        if let Some(error) = failure {
            return Err(RpcError::new(error_code::UNAVAILABLE, error));
        }
        Ok(json!({
            "text": text,
            "model": resolved.model,
            "profile_id": resolved.profile_id,
            "profile_name": resolved.profile_name,
        }))
    }

    fn call_clipboard(&self, method: &str, params: &Value) -> Result<Value, RpcError> {
        match method {
            "read_selection" => {
                let extension = GnomeExtension::connect()
                    .map_err(|error| RpcError::new(error_code::UNAVAILABLE, error.to_string()))?;
                if !extension.has_capability(SELECTION_CAPABILITY) {
                    return Err(RpcError::new(
                        error_code::UNAVAILABLE,
                        "GNOME extension does not provide selection-v1",
                    ));
                }
                let (text, source) = extension
                    .selection()
                    .map_err(|error| RpcError::new(error_code::UNAVAILABLE, error.to_string()))?;
                Ok(json!({ "text": text, "source": source }))
            }
            "paste" => {
                let text = params.get("text").and_then(Value::as_str).ok_or_else(|| {
                    RpcError::new(error_code::INVALID_PARAMS, "text string is required")
                })?;
                let scheduled = self
                    .paster
                    .paste(text)
                    .map_err(|error| RpcError::new(error_code::UNAVAILABLE, error))?;
                Ok(json!({ "scheduled": scheduled }))
            }
            "paste_target" => Ok(json!({ "target": self.paster.target() })),
            other => Err(RpcError::new(
                error_code::METHOD_NOT_FOUND,
                format!("clipboard capability has no method {other}"),
            )),
        }
    }
}

impl HostServices for AppHostServices {
    fn call(&self, capability: &str, method: &str, params: &Value) -> Result<Value, RpcError> {
        match capability {
            capability::AI => self.call_ai(method, params),
            capability::CLIPBOARD => self.call_clipboard(method, params),
            other => Err(RpcError::new(
                error_code::METHOD_NOT_FOUND,
                format!("capability {other} is not implemented"),
            )),
        }
    }
}

fn parse_ai_messages(params: &Value) -> Result<Vec<Message>, RpcError> {
    let raw_messages = params
        .get("messages")
        .and_then(Value::as_array)
        .ok_or_else(|| RpcError::new(error_code::INVALID_PARAMS, "messages array is required"))?;
    let mut messages = Vec::with_capacity(raw_messages.len());
    for entry in raw_messages {
        let role = match entry.get("role").and_then(Value::as_str) {
            Some("user") => Role::User,
            Some("assistant") => Role::Assistant,
            other => {
                return Err(RpcError::new(
                    error_code::INVALID_PARAMS,
                    format!("unsupported message role {other:?}; use \"user\" or \"assistant\""),
                ));
            }
        };
        let content = entry
            .get("content")
            .and_then(Value::as_str)
            .ok_or_else(|| {
                RpcError::new(
                    error_code::INVALID_PARAMS,
                    "message content must be a string",
                )
            })?;
        messages.push(Message {
            role,
            content: content.to_owned(),
        });
    }
    if messages.is_empty() {
        return Err(RpcError::new(
            error_code::INVALID_PARAMS,
            "messages must not be empty",
        ));
    }
    Ok(messages)
}
