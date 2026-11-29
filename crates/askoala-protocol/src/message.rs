//! JSON-RPC 2.0 envelopes and the protocol v1 methods
//! (`docs/design.md` section 6.3).

use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::Value;

use crate::view::{Status, View};

pub const PROTOCOL_VERSION: u32 = 1;

pub mod method {
    pub const INITIALIZE: &str = "initialize";
    pub const QUERY: &str = "query";
    pub const CANCEL: &str = "cancel";
    pub const INVOKE: &str = "invoke";
    /// Host → plugin request: a form was submitted.
    pub const SUBMIT: &str = "submit";
    /// Host → plugin notification with new setting values.
    pub const SETTINGS: &str = "settings";
    pub const SHUTDOWN: &str = "shutdown";
    pub const RENDER: &str = "render";
    pub const HOST_CALL: &str = "host/call";
}

pub mod error_code {
    pub const PARSE_ERROR: i64 = -32700;
    pub const INVALID_REQUEST: i64 = -32600;
    pub const METHOD_NOT_FOUND: i64 = -32601;
    pub const INVALID_PARAMS: i64 = -32602;
    pub const INTERNAL_ERROR: i64 = -32603;
    /// The capability is not granted to the plugin.
    pub const CAPABILITY_DENIED: i64 = -32001;
    /// A host-side limit, such as storage quota, was exceeded.
    pub const LIMIT_EXCEEDED: i64 = -32002;
    /// The host gave up waiting or the plugin went away.
    pub const UNAVAILABLE: i64 = -32003;
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RpcError {
    pub code: i64,
    pub message: String,
}

impl RpcError {
    #[must_use]
    pub fn new(code: i64, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }
}

impl std::fmt::Display for RpcError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} (code {})", self.message, self.code)
    }
}

impl std::error::Error for RpcError {}

/// Any JSON-RPC message; which fields are set decides the kind.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Message {
    pub jsonrpc: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub method: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub params: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<RpcError>,
}

/// A decoded message.
#[derive(Clone, Debug, PartialEq)]
pub enum Incoming {
    Request {
        id: u64,
        method: String,
        params: Value,
    },
    Notification {
        method: String,
        params: Value,
    },
    Response {
        id: u64,
        result: Result<Value, RpcError>,
    },
}

impl Message {
    fn base() -> Self {
        Self {
            jsonrpc: "2.0".to_owned(),
            ..Self::default()
        }
    }

    #[must_use]
    pub fn request(id: u64, method: &str, params: impl Serialize) -> Self {
        Self {
            id: Some(id),
            method: Some(method.to_owned()),
            params: Some(to_value(params)),
            ..Self::base()
        }
    }

    #[must_use]
    pub fn notification(method: &str, params: impl Serialize) -> Self {
        Self {
            method: Some(method.to_owned()),
            params: Some(to_value(params)),
            ..Self::base()
        }
    }

    #[must_use]
    pub fn response(id: u64, result: Result<Value, RpcError>) -> Self {
        let (result, error) = match result {
            Ok(value) => (Some(value), None),
            Err(error) => (None, Some(error)),
        };
        Self {
            id: Some(id),
            result,
            error,
            ..Self::base()
        }
    }

    /// Parses a frame body.
    ///
    /// # Errors
    ///
    /// Returns a JSON-RPC error for invalid JSON or an envelope that is
    /// neither a request, a notification nor a response.
    pub fn decode(body: &[u8]) -> Result<Incoming, RpcError> {
        let message: Self = serde_json::from_slice(body)
            .map_err(|error| RpcError::new(error_code::PARSE_ERROR, error.to_string()))?;
        if message.jsonrpc != "2.0" {
            return Err(RpcError::new(
                error_code::INVALID_REQUEST,
                "jsonrpc must be \"2.0\"",
            ));
        }
        let params = message.params.unwrap_or(Value::Null);
        match (message.id, message.method) {
            (Some(id), Some(method)) => Ok(Incoming::Request { id, method, params }),
            (None, Some(method)) => Ok(Incoming::Notification { method, params }),
            (Some(id), None) => Ok(Incoming::Response {
                id,
                result: match message.error {
                    Some(error) => Err(error),
                    None => Ok(message.result.unwrap_or(Value::Null)),
                },
            }),
            (None, None) => Err(RpcError::new(
                error_code::INVALID_REQUEST,
                "message has neither id nor method",
            )),
        }
    }

    /// # Panics
    ///
    /// Never: protocol messages only contain JSON-representable data.
    #[must_use]
    pub fn encode(&self) -> Vec<u8> {
        serde_json::to_vec(self).expect("protocol messages are valid JSON")
    }
}

fn to_value(value: impl Serialize) -> Value {
    serde_json::to_value(value).unwrap_or(Value::Null)
}

/// Decodes method parameters.
///
/// # Errors
///
/// Returns an `INVALID_PARAMS` error when `params` has the wrong shape.
pub fn params<T: DeserializeOwned>(params: Value) -> Result<T, RpcError> {
    serde_json::from_value(params)
        .map_err(|error| RpcError::new(error_code::INVALID_PARAMS, error.to_string()))
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct InitializeParams {
    pub protocol_version: u32,
    pub host_version: String,
    pub command_id: String,
    /// Capabilities the plugin may use through `host/call`.
    pub capabilities: Vec<String>,
    /// Values of the plugin's declared settings, secrets included.
    #[serde(default)]
    pub settings: serde_json::Map<String, Value>,
}

/// Host → plugin notification: settings changed. Only sent to plugins
/// whose `InitializeResult` set `live_settings`; others are restarted.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SettingsParams {
    pub settings: serde_json::Map<String, Value>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct InitializeResult {
    pub protocol_version: u32,
    #[serde(default)]
    pub plugin_version: String,
    /// The plugin applies `settings` notifications without a restart.
    #[serde(default)]
    pub live_settings: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct QueryParams {
    /// Command id within the plugin, as declared in `[[commands]]`.
    pub command: String,
    pub query_id: u64,
    pub text: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CancelParams {
    pub query_id: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct InvokeParams {
    /// Command id within the plugin, as declared in `[[commands]]`.
    pub command: String,
    pub item_id: String,
    pub action_id: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InvokeOutcome {
    Close,
    KeepOpen,
    Refresh,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct InvokeResult {
    pub outcome: InvokeOutcome,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubmitParams {
    /// Command id within the plugin, as declared in `[[commands]]`.
    pub command: String,
    pub form_id: String,
    pub values: crate::view::FormValues,
}

/// Errors by field id keep the form open; the key `""` is a message for
/// the whole form. An inline `notice` also keeps the form open with a success
/// banner (e.g. after clicking a secondary "Test" button). Without errors or a
/// notice, the form closes and `outcome` applies.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubmitResult {
    pub outcome: InvokeOutcome,
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub errors: std::collections::BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notice: Option<String>,
}

impl SubmitResult {
    #[must_use]
    pub fn done(outcome: InvokeOutcome) -> Self {
        Self {
            outcome,
            errors: std::collections::BTreeMap::new(),
            notice: None,
        }
    }

    #[must_use]
    pub fn error(field: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            outcome: InvokeOutcome::KeepOpen,
            errors: [(field.into(), message.into())].into(),
            notice: None,
        }
    }

    #[must_use]
    pub fn notice(message: impl Into<String>) -> Self {
        Self {
            outcome: InvokeOutcome::KeepOpen,
            errors: std::collections::BTreeMap::new(),
            notice: Some(message.into()),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RenderParams {
    pub query_id: u64,
    #[serde(default)]
    pub view: Option<View>,
    pub status: Status,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct HostCallParams {
    pub capability: String,
    pub method: String,
    #[serde(default)]
    pub params: Value,
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{Incoming, Message, RenderParams, error_code, method};
    use crate::view::Status;

    #[test]
    fn round_trips_each_message_kind() {
        let render = RenderParams {
            query_id: 3,
            view: None,
            status: Status::Error("boom".to_owned()),
        };
        let request =
            Message::request(1, method::INVOKE, json!({"item_id": "a", "action_id": "b"}));
        let note = Message::notification(method::RENDER, &render);
        let ok = Message::response(1, Ok(json!({"outcome": "close"})));
        let err = Message::response(
            2,
            Err(super::RpcError::new(error_code::CAPABILITY_DENIED, "no")),
        );

        assert!(matches!(
            Message::decode(&request.encode()).unwrap(),
            Incoming::Request { id: 1, .. }
        ));
        let Incoming::Notification { params, .. } = Message::decode(&note.encode()).unwrap() else {
            panic!("expected notification");
        };
        assert_eq!(super::params::<RenderParams>(params).unwrap(), render);
        assert!(matches!(
            Message::decode(&ok.encode()).unwrap(),
            Incoming::Response {
                id: 1,
                result: Ok(_)
            }
        ));
        assert!(matches!(
            Message::decode(&err.encode()).unwrap(),
            Incoming::Response { result: Err(e), .. } if e.code == error_code::CAPABILITY_DENIED
        ));
    }

    #[test]
    fn rejects_invalid_json_and_envelopes() {
        assert_eq!(
            Message::decode(b"{oops").unwrap_err().code,
            error_code::PARSE_ERROR
        );
        assert_eq!(
            Message::decode(br#"{"jsonrpc":"1.0","method":"x"}"#)
                .unwrap_err()
                .code,
            error_code::INVALID_REQUEST
        );
        assert_eq!(
            Message::decode(br#"{"jsonrpc":"2.0"}"#).unwrap_err().code,
            error_code::INVALID_REQUEST
        );
    }

    #[test]
    fn view_wire_format_is_snake_case_and_tolerates_missing_fields() {
        let params: RenderParams = serde_json::from_value(json!({
            "query_id": 1,
            "status": "ready",
            "view": {"list": {"items": [{"id": "a", "title": "A",
                "actions": [{"id": "c", "title": "Copy", "kind": {"copy_text": {"text": "A"}}}]}]}}
        }))
        .unwrap();
        assert_eq!(params.status, Status::Ready);
        assert!(params.view.is_some());
    }
}
