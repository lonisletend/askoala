//! Write Askoala plugins in Rust.
//!
//! Implement [`Plugin`] and call [`run`] from `main`. A plugin offers one or
//! more commands (`[[commands]]` in `plugin.toml`); [`Query::command`] says
//! which one is asked. The SDK speaks protocol
//! v1 on stdin/stdout (`docs/design.md` section 6.3); write logs to stderr,
//! never to stdout.
//!
//! ```no_run
//! use askoala_plugin_sdk::{Plugin, Query, view::{ListItem, ListView, Status, View}};
//!
//! struct Hello;
//!
//! impl Plugin for Hello {
//!     fn query(&self, text: &str, query: &Query) {
//!         let title = match query.command() {
//!             "shout" => format!("HELLO {}", text.to_uppercase()),
//!             _ => format!("Hello {text}"),
//!         };
//!         let item = ListItem { id: "1".into(), title, ..ListItem::default() };
//!         query.render(Some(View::List(ListView { items: vec![item], ..ListView::default() })), Status::Ready);
//!     }
//! }
//!
//! fn main() -> std::process::ExitCode {
//!     askoala_plugin_sdk::run(Hello)
//! }
//! ```

use std::{
    collections::HashMap,
    io::{self, BufReader},
    process::ExitCode,
    sync::{
        Arc, Mutex, RwLock,
        atomic::{AtomicU64, Ordering},
        mpsc::{self, RecvTimeoutError},
    },
    thread,
    time::Duration,
};

use askoala_protocol::{
    framing::{FrameError, read_frame, write_frame},
    manifest::capability,
    message::{
        CancelParams, HostCallParams, Incoming, InitializeParams, InitializeResult, InvokeParams,
        InvokeResult, Message, PROTOCOL_VERSION, QueryParams, RenderParams, SettingsParams,
        SubmitParams, method, params,
    },
    view::{Status, View},
};
pub use askoala_protocol::{
    message::{InvokeOutcome, RpcError, SubmitResult, error_code},
    view,
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

/// How long a standard host call may take before the SDK gives up.
const HOST_CALL_TIMEOUT: Duration = Duration::from_secs(5);
/// How long an AI completion host call may take before the SDK gives up.
const AI_CALL_TIMEOUT: Duration = Duration::from_secs(120);

/// One chat message passed to [`Host::ai_complete`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AiMessage {
    /// `"user"` or `"assistant"`.
    pub role: String,
    pub content: String,
}

impl AiMessage {
    #[must_use]
    pub fn user(content: impl Into<String>) -> Self {
        Self {
            role: "user".to_owned(),
            content: content.into(),
        }
    }

    #[must_use]
    pub fn assistant(content: impl Into<String>) -> Self {
        Self {
            role: "assistant".to_owned(),
            content: content.into(),
        }
    }
}

/// Request parameters for [`Host::ai_complete`].
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct AiRequest {
    /// Optional profile ID from [`Host::ai_profiles`]; omitted uses the host's
    /// default AI provider profile.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub system: Option<String>,
    pub messages: Vec<AiMessage>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub temperature: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_tokens: Option<u32>,
}

/// Public summary of one host-configured AI provider profile (never contains API keys).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AiProfileInfo {
    pub id: String,
    pub name: String,
    pub protocol: String,
    pub model: String,
}

/// Result returned by [`Host::ai_profiles`].
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AiProfiles {
    #[serde(default)]
    pub default_profile: Option<String>,
    #[serde(default)]
    pub profiles: Vec<AiProfileInfo>,
}

/// Result returned by [`Host::ai_complete`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AiResponse {
    pub text: String,
    pub model: String,
    pub profile_id: String,
    pub profile_name: String,
}

/// Text read from the active desktop selection or clipboard via
/// [`Host::clipboard_read_selection`].
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Selection {
    pub text: String,
    /// `"selection"`, `"clipboard"`, or `""` when nothing is available.
    pub source: String,
}

/// Plugin behaviour. Both methods run on worker threads and may block.
pub trait Plugin: Send + Sync + 'static {
    /// Produces results for `text`. Call [`Query::render`] one or more times;
    /// the last call should carry a non-loading status.
    fn query(&self, text: &str, query: &Query);

    /// Runs an action of kind `provider` from a rendered item.
    /// `command` is the command whose view the item came from.
    fn invoke(
        &self,
        _command: &str,
        _item_id: &str,
        _action_id: &str,
        _host: &Host,
    ) -> InvokeOutcome {
        InvokeOutcome::Close
    }

    /// Called after the user changed this plugin's settings; read them with
    /// [`Host::setting`]. Most plugins read settings per query and need
    /// nothing here.
    fn settings_changed(&self, _host: &Host) {}

    /// Handles a form opened by an action of kind `form`. Return errors by
    /// field id (`""` for the whole form) to keep it open.
    fn submit(
        &self,
        _command: &str,
        _form_id: &str,
        _values: &view::FormValues,
        _host: &Host,
    ) -> SubmitResult {
        SubmitResult::error("", "This plugin does not accept forms")
    }
}

/// Serialized writer shared by all threads.
#[derive(Clone)]
struct Output(Arc<Mutex<io::Stdout>>);

impl Output {
    fn send(&self, message: &Message) {
        let Ok(mut stdout) = self.0.lock() else {
            return;
        };
        if let Err(error) = write_frame(&mut *stdout, &message.encode()) {
            eprintln!("askoala-plugin-sdk: failed to write to the host: {error}");
        }
    }
}

type Pending = Arc<Mutex<HashMap<u64, mpsc::Sender<Result<Value, RpcError>>>>>;

/// Access to host capabilities granted in the manifest.
#[derive(Clone)]
pub struct Host {
    output: Output,
    pending: Pending,
    next_id: Arc<AtomicU64>,
    capabilities: Arc<Vec<String>>,
    settings: Arc<RwLock<Map<String, Value>>>,
}

impl Host {
    /// A setting declared in `plugin.toml`, with the user's value or the
    /// default. Secrets arrive here too; never log or render them.
    #[must_use]
    pub fn setting(&self, id: &str) -> Option<Value> {
        self.settings.read().ok()?.get(id).cloned()
    }

    /// A text, secret or select setting; empty when unset.
    #[must_use]
    pub fn setting_str(&self, id: &str) -> String {
        self.setting(id)
            .and_then(|value| value.as_str().map(str::to_owned))
            .unwrap_or_default()
    }

    /// Capabilities the host granted at startup.
    #[must_use]
    pub fn capabilities(&self) -> &[String] {
        &self.capabilities
    }

    /// Calls a host capability and waits up to the default timeout (5s).
    ///
    /// # Errors
    ///
    /// Returns the host's error, e.g. `CAPABILITY_DENIED`, or `UNAVAILABLE`
    /// after a timeout.
    pub fn call(&self, capability: &str, method: &str, params: Value) -> Result<Value, RpcError> {
        self.call_with_timeout(capability, method, params, HOST_CALL_TIMEOUT)
    }

    /// Calls a host capability with a custom timeout.
    ///
    /// # Errors
    ///
    /// Returns the host's error, e.g. `CAPABILITY_DENIED`, or `UNAVAILABLE`
    /// after `timeout`.
    pub fn call_with_timeout(
        &self,
        capability: &str,
        method: &str,
        params: Value,
        timeout: Duration,
    ) -> Result<Value, RpcError> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (sender, receiver) = mpsc::channel();
        if let Ok(mut pending) = self.pending.lock() {
            pending.insert(id, sender);
        }
        self.output.send(&Message::request(
            id,
            method::HOST_CALL,
            HostCallParams {
                capability: capability.to_owned(),
                method: method.to_owned(),
                params,
            },
        ));
        let result = receiver.recv_timeout(timeout);
        if let Ok(mut pending) = self.pending.lock() {
            pending.remove(&id);
        }
        match result {
            Ok(result) => result,
            Err(RecvTimeoutError::Timeout | RecvTimeoutError::Disconnected) => Err(RpcError::new(
                error_code::UNAVAILABLE,
                format!("host did not answer {capability}.{method}"),
            )),
        }
    }

    /// Reads a value from the plugin's private storage.
    ///
    /// # Errors
    ///
    /// See [`Host::call`]; requires the `storage` capability.
    pub fn storage_get(&self, key: &str) -> Result<Option<Value>, RpcError> {
        let value = self.call(capability::STORAGE, "get", json!({ "key": key }))?;
        Ok((!value.is_null()).then_some(value))
    }

    /// Stores a JSON value under `key`.
    ///
    /// # Errors
    ///
    /// See [`Host::call`]; fails with `LIMIT_EXCEEDED` past the quota.
    pub fn storage_set(&self, key: &str, value: &Value) -> Result<(), RpcError> {
        self.call(
            capability::STORAGE,
            "set",
            json!({ "key": key, "value": value }),
        )
        .map(drop)
    }

    /// # Errors
    ///
    /// See [`Host::call`].
    pub fn storage_delete(&self, key: &str) -> Result<(), RpcError> {
        self.call(capability::STORAGE, "delete", json!({ "key": key }))
            .map(drop)
    }

    /// Lists AI provider profiles configured in Askoala (no secrets included).
    ///
    /// # Errors
    ///
    /// See [`Host::call`]; requires the `ai` capability.
    pub fn ai_profiles(&self) -> Result<AiProfiles, RpcError> {
        let value = self.call(capability::AI, "profiles", json!({}))?;
        serde_json::from_value(value)
            .map_err(|error| RpcError::new(error_code::INTERNAL_ERROR, error.to_string()))
    }

    /// Runs a completion using Askoala's configured AI provider (default profile
    /// or `request.profile`).
    ///
    /// # Errors
    ///
    /// See [`Host::call_with_timeout`]; requires the `ai` capability.
    pub fn ai_complete(&self, request: &AiRequest) -> Result<AiResponse, RpcError> {
        let params = serde_json::to_value(request)
            .map_err(|error| RpcError::new(error_code::INVALID_PARAMS, error.to_string()))?;
        let value = self.call_with_timeout(capability::AI, "complete", params, AI_CALL_TIMEOUT)?;
        serde_json::from_value(value)
            .map_err(|error| RpcError::new(error_code::INTERNAL_ERROR, error.to_string()))
    }

    /// Reads the active desktop primary selection, falling back to the
    /// clipboard (skipping password-manager secrets).
    ///
    /// # Errors
    ///
    /// See [`Host::call`]; requires the `clipboard` capability.
    pub fn clipboard_read_selection(&self) -> Result<Selection, RpcError> {
        let value = self.call(capability::CLIPBOARD, "read_selection", json!({}))?;
        serde_json::from_value(value)
            .map_err(|error| RpcError::new(error_code::INTERNAL_ERROR, error.to_string()))
    }

    /// Copies `text` and pastes it into the window that was active before
    /// Askoala. Returns `true` if paste was scheduled, `false` if only copied.
    ///
    /// # Errors
    ///
    /// See [`Host::call`]; requires the `clipboard` capability.
    pub fn clipboard_paste(&self, text: &str) -> Result<bool, RpcError> {
        let value = self.call(capability::CLIPBOARD, "paste", json!({ "text": text }))?;
        Ok(value
            .get("scheduled")
            .and_then(Value::as_bool)
            .unwrap_or(false))
    }

    /// Returns the name of the application [`Host::clipboard_paste`] would
    /// paste into, if any.
    ///
    /// # Errors
    ///
    /// See [`Host::call`]; requires the `clipboard` capability.
    pub fn clipboard_paste_target(&self) -> Result<Option<String>, RpcError> {
        let value = self.call(capability::CLIPBOARD, "paste_target", json!({}))?;
        Ok(value
            .get("target")
            .and_then(Value::as_str)
            .filter(|name| !name.is_empty())
            .map(str::to_owned))
    }
}

/// One query from the host.
pub struct Query {
    id: u64,
    command: String,
    latest: Arc<AtomicU64>,
    output: Output,
    host: Host,
}

impl Query {
    /// The command being queried, as declared in `[[commands]]`.
    #[must_use]
    pub fn command(&self) -> &str {
        &self.command
    }

    #[must_use]
    pub fn id(&self) -> u64 {
        self.id
    }

    /// True once the host started a newer query or cancelled this one;
    /// long-running plugins should poll it and return early.
    #[must_use]
    pub fn is_cancelled(&self) -> bool {
        self.latest.load(Ordering::Acquire) != self.id
    }

    /// Sends results unless the query was cancelled. Returns whether it was sent.
    #[allow(
        clippy::must_use_candidate,
        reason = "plugins usually ignore the result"
    )]
    pub fn render(&self, view: Option<View>, status: Status) -> bool {
        if self.is_cancelled() {
            return false;
        }
        self.output.send(&Message::notification(
            method::RENDER,
            RenderParams {
                query_id: self.id,
                view,
                status,
            },
        ));
        true
    }

    #[must_use]
    pub fn host(&self) -> &Host {
        &self.host
    }
}

/// Runs the plugin until the host closes stdin or sends `shutdown`.
pub fn run(plugin: impl Plugin) -> ExitCode {
    let output = Output(Arc::new(Mutex::new(io::stdout())));
    let mut dispatcher = Dispatcher {
        plugin: Arc::new(plugin),
        host: Host {
            output: output.clone(),
            pending: Arc::default(),
            // Host calls use ids from 1; the host's requests have their own space.
            next_id: Arc::new(AtomicU64::new(1)),
            capabilities: Arc::default(),
            settings: Arc::default(),
        },
        output,
        latest: Arc::new(AtomicU64::new(0)),
    };
    let mut stdin = BufReader::new(io::stdin().lock());
    loop {
        let body = match read_frame(&mut stdin) {
            Ok(body) => body,
            Err(FrameError::Closed) => return ExitCode::SUCCESS,
            Err(error) => {
                eprintln!("askoala-plugin-sdk: {error}");
                return ExitCode::FAILURE;
            }
        };
        let keep_running = match Message::decode(&body) {
            Ok(Incoming::Request { id, method, params }) => dispatcher.request(id, &method, params),
            Ok(Incoming::Notification { method, params }) => {
                dispatcher.notification(&method, params);
                true
            }
            Ok(Incoming::Response { id, result }) => {
                dispatcher.response(id, result);
                true
            }
            Err(error) => {
                eprintln!("askoala-plugin-sdk: ignoring invalid message: {error}");
                true
            }
        };
        if !keep_running {
            return ExitCode::SUCCESS;
        }
    }
}

struct Dispatcher<P> {
    plugin: Arc<P>,
    host: Host,
    output: Output,
    /// Id of the current query; 0 when cancelled.
    latest: Arc<AtomicU64>,
}

impl<P: Plugin> Dispatcher<P> {
    /// Returns false after `shutdown`.
    fn request(&mut self, id: u64, name: &str, value: Value) -> bool {
        let result = match name {
            method::INITIALIZE => self.initialize(value),
            method::INVOKE => {
                let plugin = Arc::clone(&self.plugin);
                let host = self.host.clone();
                let output = self.output.clone();
                thread::spawn(move || {
                    let result = params::<InvokeParams>(value).map(|invoke| {
                        let outcome = plugin.invoke(
                            &invoke.command,
                            &invoke.item_id,
                            &invoke.action_id,
                            &host,
                        );
                        json!(InvokeResult { outcome })
                    });
                    output.send(&Message::response(id, result));
                });
                return true;
            }
            method::SUBMIT => {
                let plugin = Arc::clone(&self.plugin);
                let host = self.host.clone();
                let output = self.output.clone();
                thread::spawn(move || {
                    let result = params::<SubmitParams>(value).map(|submit| {
                        json!(plugin.submit(
                            &submit.command,
                            &submit.form_id,
                            &submit.values,
                            &host
                        ))
                    });
                    output.send(&Message::response(id, result));
                });
                return true;
            }
            method::SHUTDOWN => {
                self.output.send(&Message::response(id, Ok(Value::Null)));
                return false;
            }
            other => Err(RpcError::new(
                error_code::METHOD_NOT_FOUND,
                format!("unknown method {other}"),
            )),
        };
        self.output.send(&Message::response(id, result));
        true
    }

    fn initialize(&mut self, value: Value) -> Result<Value, RpcError> {
        let init = params::<InitializeParams>(value)?;
        if init.protocol_version != PROTOCOL_VERSION {
            return Err(RpcError::new(
                error_code::INVALID_PARAMS,
                format!(
                    "plugin speaks protocol {PROTOCOL_VERSION}, host offered {}",
                    init.protocol_version
                ),
            ));
        }
        self.host.capabilities = Arc::new(init.capabilities);
        if let Ok(mut settings) = self.host.settings.write() {
            *settings = init.settings;
        }
        Ok(json!(InitializeResult {
            protocol_version: PROTOCOL_VERSION,
            plugin_version: String::new(),
            // Host::setting always reads the newest values.
            live_settings: true,
        }))
    }

    fn notification(&self, name: &str, value: Value) {
        match name {
            method::QUERY => match params::<QueryParams>(value) {
                Ok(query) => {
                    self.latest.store(query.query_id, Ordering::Release);
                    let plugin = Arc::clone(&self.plugin);
                    let cx = Query {
                        id: query.query_id,
                        command: query.command,
                        latest: Arc::clone(&self.latest),
                        output: self.output.clone(),
                        host: self.host.clone(),
                    };
                    thread::spawn(move || plugin.query(&query.text, &cx));
                }
                Err(error) => eprintln!("askoala-plugin-sdk: bad query: {error}"),
            },
            method::SETTINGS => match params::<SettingsParams>(value) {
                Ok(update) => {
                    if let Ok(mut settings) = self.host.settings.write() {
                        *settings = update.settings;
                    }
                    let plugin = Arc::clone(&self.plugin);
                    let host = self.host.clone();
                    thread::spawn(move || plugin.settings_changed(&host));
                }
                Err(error) => eprintln!("askoala-plugin-sdk: bad settings: {error}"),
            },
            method::CANCEL => {
                if let Ok(cancel) = params::<CancelParams>(value) {
                    let _ = self.latest.compare_exchange(
                        cancel.query_id,
                        0,
                        Ordering::AcqRel,
                        Ordering::Acquire,
                    );
                }
            }
            _ => {}
        }
    }

    fn response(&self, id: u64, result: Result<Value, RpcError>) {
        let sender = self
            .host
            .pending
            .lock()
            .ok()
            .and_then(|mut pending| pending.remove(&id));
        if let Some(sender) = sender {
            let _ = sender.send(result);
        }
    }
}
