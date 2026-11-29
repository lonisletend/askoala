//! Adapts one plugin process to the `Provider` interface.
//!
//! The process starts on the first query and stays running. A reader thread
//! owns its stdout: it forwards `render` for the current query only, answers
//! `host/call` through the capability broker and resolves responses. Any
//! protocol violation or exit ends the process; the next query restarts it
//! with backoff, and repeated crashes open a circuit breaker.

use std::{
    collections::{BTreeMap, HashMap},
    io::{BufRead, BufReader},
    path::PathBuf,
    process::{Child, ChildStdin, Stdio},
    sync::{
        Arc, Mutex, MutexGuard,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc::{self, RecvTimeoutError},
    },
    thread,
    time::{Duration, Instant, SystemTime},
};

use askoala_core::{
    provider::{ActionOutcome, CommandInfo, FormOutcome, Provider, QueryContext},
    view::{Action, Form, FormValues, Icon, ListItem, ListView, Status, View},
};
use askoala_protocol::{
    framing::{FrameError, read_frame, write_frame},
    limits::MAX_ACTIONS,
    limits::check_view,
    manifest::{CommandSpec, Manifest, capability},
    message::{
        CancelParams, HostCallParams, Incoming, InitializeParams, InitializeResult, InvokeOutcome,
        InvokeParams, InvokeResult, Message, PROTOCOL_VERSION, QueryParams, RenderParams, RpcError,
        SettingsParams, SubmitParams, SubmitResult, error_code, method, params,
    },
};
use serde_json::Value;
use tracing::{info, warn};

use crate::{
    sandbox::{self, SandboxConfig},
    settings::{PluginSettings, SETTINGS_ACTION, SETTINGS_FORM, SecretStore},
    storage::PluginStorage,
};

const INITIALIZE_TIMEOUT: Duration = Duration::from_secs(5);
const INVOKE_TIMEOUT: Duration = Duration::from_secs(5);
const SUBMIT_TIMEOUT: Duration = Duration::from_secs(60);
const CRASH_WINDOW: Duration = Duration::from_secs(60);
const CRASH_LIMIT: usize = 5;
const MAX_BACKOFF: Duration = Duration::from_secs(16);
const MAX_LOG_LINE: usize = 4096;
/// Recent errors kept for the plugin manager's detail pane.
const RECENT_ERRORS: usize = 5;

/// Optional host-side capability broker implemented by the application for
/// capabilities beyond plugin-private storage (such as `ai` and `clipboard`).
pub trait HostServices: Send + Sync + std::fmt::Debug {
    /// Handles a granted `host/call` request.
    ///
    /// # Errors
    ///
    /// Returns a JSON-RPC error if the method is unknown, parameters are
    /// invalid, or the underlying desktop/AI service fails.
    fn call(&self, capability: &str, method: &str, params: &Value) -> Result<Value, RpcError>;
}

/// Host settings shared by all plugins.
#[derive(Clone, Debug)]
pub struct RuntimeConfig {
    pub host_version: String,
    /// `$XDG_DATA_HOME/askoala`; plugin storage lives below it.
    pub data_dir: PathBuf,
    /// `$XDG_CONFIG_HOME/askoala`; plugin settings live below it.
    pub config_dir: PathBuf,
    pub sandbox: SandboxConfig,
    /// Where secret plugin settings are kept.
    pub secrets: Arc<dyn SecretStore>,
    /// Optional handler for extra capabilities (`ai`, `clipboard`).
    pub services: Option<Arc<dyn HostServices>>,
}

pub struct ExternalPlugin {
    inner: Arc<Inner>,
}

struct Inner {
    manifest: Manifest,
    /// Capabilities the user granted; a subset of the manifest's.
    granted: Vec<String>,
    executable: PathBuf,
    dir: PathBuf,
    config: RuntimeConfig,
    storage: PluginStorage,
    settings: PluginSettings,
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    connection: Option<Arc<Connection>>,
    crashes: Vec<Instant>,
    /// Earliest time the next start may happen.
    next_start: Option<Instant>,
    /// Circuit breaker: no starts before this time.
    open_until: Option<Instant>,
    /// Newest last.
    errors: Vec<(SystemTime, String)>,
    /// Removed or disabled; never starts again.
    retired: bool,
}

/// Runtime health shown by the plugin manager.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Health {
    pub pid: Option<u32>,
    /// Crashes within the last minute.
    pub recent_crashes: usize,
    /// Seconds until the circuit breaker closes.
    pub breaker_open_for: Option<u64>,
    /// Newest last.
    pub errors: Vec<(SystemTime, String)>,
}

struct Connection {
    stdin: Mutex<ChildStdin>,
    child: Mutex<Child>,
    pending: Mutex<HashMap<u64, mpsc::Sender<Result<Value, RpcError>>>>,
    next_id: AtomicU64,
    active: Mutex<Option<QueryContext>>,
    alive: AtomicBool,
    /// The plugin applies `settings` notifications without a restart.
    live_settings: AtomicBool,
}

impl ExternalPlugin {
    /// `granted` limits what `host/call` accepts; capabilities the manifest
    /// does not declare are dropped.
    #[must_use]
    pub fn new(
        dir: PathBuf,
        manifest: Manifest,
        granted: &[String],
        config: &RuntimeConfig,
    ) -> Self {
        let granted = manifest
            .capabilities
            .iter()
            .filter(|capability| granted.contains(capability))
            .cloned()
            .collect();
        Self {
            inner: Arc::new(Inner {
                granted,
                executable: dir.join(&manifest.entrypoint),
                storage: PluginStorage::new(&config.data_dir, &manifest.id),
                settings: PluginSettings::new(&config.config_dir, &manifest.id),
                dir,
                manifest,
                config: config.clone(),
                state: Mutex::new(State::default()),
            }),
        }
    }

    /// Process id of the running plugin, for diagnostics and tests.
    #[must_use]
    pub fn pid(&self) -> Option<u32> {
        let state = lock(&self.inner.state);
        state
            .connection
            .as_ref()
            .filter(|connection| connection.alive.load(Ordering::Acquire))
            .map(|connection| lock(&connection.child).id())
    }

    #[must_use]
    pub fn manifest(&self) -> &Manifest {
        &self.inner.manifest
    }

    #[must_use]
    pub fn dir(&self) -> &PathBuf {
        &self.inner.dir
    }

    #[must_use]
    pub fn granted(&self) -> &[String] {
        &self.inner.granted
    }

    #[must_use]
    pub fn health(&self) -> Health {
        let pid = self.pid();
        let state = lock(&self.inner.state);
        let now = Instant::now();
        Health {
            pid,
            recent_crashes: state
                .crashes
                .iter()
                .filter(|at| now.duration_since(**at) < CRASH_WINDOW)
                .count(),
            breaker_open_for: state
                .open_until
                .filter(|until| *until > now)
                .map(|until| (until - now).as_secs() + 1),
            errors: state.errors.clone(),
        }
    }

    #[must_use]
    pub fn has_settings(&self) -> bool {
        !self.inner.manifest.settings.is_empty()
    }

    /// The host-rendered form for this plugin's settings.
    #[must_use]
    pub fn settings_form(&self) -> Form {
        self.inner
            .settings
            .form(&self.inner.manifest, self.inner.config.secrets.as_ref())
    }

    /// Titles of required settings that still need a value.
    #[must_use]
    pub fn missing_settings(&self) -> Vec<String> {
        self.inner
            .settings
            .missing(&self.inner.manifest, self.inner.config.secrets.as_ref())
    }

    /// Validates and stores the settings form, then tells the running
    /// plugin, or restarts it when it cannot apply them live.
    ///
    /// # Errors
    ///
    /// Returns messages by field id.
    pub fn save_settings(&self, values: &FormValues) -> Result<(), BTreeMap<String, String>> {
        let inner = &self.inner;
        inner
            .settings
            .submit(&inner.manifest, values, inner.config.secrets.as_ref())?;
        info!(plugin = %inner.manifest.id, "plugin settings saved");
        let connection = lock(&inner.state)
            .connection
            .clone()
            .filter(|connection| connection.alive.load(Ordering::Acquire));
        match connection {
            Some(connection) if connection.live_settings.load(Ordering::Acquire) => {
                connection.notify(
                    method::SETTINGS,
                    SettingsParams {
                        settings: inner
                            .settings
                            .values(&inner.manifest, inner.config.secrets.as_ref()),
                    },
                );
            }
            Some(_) => self.restart(),
            None => {}
        }
        Ok(())
    }

    /// Asks for required settings instead of querying the plugin.
    fn setup_view(&self, missing: &[String]) -> View {
        let name = &self.inner.manifest.name;
        View::List(ListView {
            items: vec![ListItem {
                id: SETTINGS_ACTION.to_owned(),
                title: format!("Set up {name}"),
                subtitle: Some(format!("Needs {}", missing.join(", "))),
                icon: Some(Icon::Glyph("⚙".to_owned())),
                actions: vec![Action::form(
                    SETTINGS_ACTION,
                    "Open Settings",
                    self.settings_form(),
                )],
                ..ListItem::default()
            }],
            empty_text: None,
            show_detail: false,
        })
    }

    /// Stops the process and clears backoff and the circuit breaker; the
    /// next query starts it again.
    pub fn restart(&self) {
        let connection = {
            let mut state = lock(&self.inner.state);
            state.crashes.clear();
            state.next_start = None;
            state.open_until = None;
            state.connection.take()
        };
        if let Some(connection) = connection {
            info!(plugin = %self.inner.manifest.id, "restarting plugin");
            connection.terminate();
        }
    }

    /// Stops the process for good, e.g. after the plugin was disabled or
    /// uninstalled while a window still holds this provider.
    pub fn retire(&self) {
        let connection = {
            let mut state = lock(&self.inner.state);
            state.retired = true;
            state.connection.take()
        };
        if let Some(connection) = connection {
            info!(plugin = %self.inner.manifest.id, "stopping plugin");
            connection.terminate();
        }
    }
}

impl Drop for ExternalPlugin {
    fn drop(&mut self) {
        self.retire();
    }
}

impl ExternalPlugin {
    fn query(&self, command: &str, text: &str, cx: &QueryContext) {
        // Required settings come first; the plugin is not asked until then.
        let missing = self.missing_settings();
        if !missing.is_empty() {
            cx.send(Some(self.setup_view(&missing)), Status::Ready);
            return;
        }
        let connection = match Inner::connection(&self.inner, Some(cx)) {
            Ok(connection) => connection,
            Err(message) => {
                cx.send(None, Status::Error(message));
                return;
            }
        };
        let previous = lock(&connection.active).replace(cx.clone());
        if let Some(previous) = previous.filter(|previous| previous.query_id() != cx.query_id()) {
            connection.notify(
                method::CANCEL,
                CancelParams {
                    query_id: previous.query_id(),
                },
            );
        }
        connection.notify(
            method::QUERY,
            QueryParams {
                command: command.to_owned(),
                query_id: cx.query_id(),
                text: text.to_owned(),
            },
        );
    }

    fn invoke(&self, command: &str, item_id: &str, action_id: &str) -> ActionOutcome {
        let result = Inner::connection(&self.inner, None).and_then(|connection| {
            connection
                .request(
                    method::INVOKE,
                    InvokeParams {
                        command: command.to_owned(),
                        item_id: item_id.to_owned(),
                        action_id: action_id.to_owned(),
                    },
                    INVOKE_TIMEOUT,
                )
                .and_then(params::<InvokeResult>)
                .map_err(|error| error.to_string())
        });
        match result {
            Ok(InvokeResult { outcome: result }) => outcome(result),
            Err(error) => {
                warn!(plugin = %self.inner.manifest.id, %error, "plugin action failed");
                Inner::record_error(
                    &mut lock(&self.inner.state),
                    &format!("action {action_id} failed: {error}"),
                );
                ActionOutcome::KeepOpen
            }
        }
    }

    fn submit(&self, command: &str, form_id: &str, values: &FormValues) -> FormOutcome {
        if form_id == SETTINGS_FORM {
            return match self.save_settings(values) {
                Ok(()) => FormOutcome::done(ActionOutcome::Refresh),
                Err(errors) => FormOutcome {
                    outcome: ActionOutcome::KeepOpen,
                    errors,
                    notice: None,
                },
            };
        }
        let result = Inner::connection(&self.inner, None).and_then(|connection| {
            connection
                .request(
                    method::SUBMIT,
                    SubmitParams {
                        command: command.to_owned(),
                        form_id: form_id.to_owned(),
                        values: values.clone(),
                    },
                    SUBMIT_TIMEOUT,
                )
                .and_then(params::<SubmitResult>)
                .map_err(|error| error.to_string())
        });
        match result {
            Ok(result) => FormOutcome {
                outcome: outcome(result.outcome),
                errors: result.errors,
                notice: result.notice,
            },
            Err(error) => {
                warn!(plugin = %self.inner.manifest.id, %error, "plugin form failed");
                Inner::record_error(
                    &mut lock(&self.inner.state),
                    &format!("form {form_id} failed: {error}"),
                );
                FormOutcome::error(
                    "",
                    format!(
                        "{} did not accept the form: {error}",
                        self.inner.manifest.name
                    ),
                )
            }
        }
    }
}

/// One `[[commands]]` entry of a plugin; all of them share the plugin's
/// process, settings, storage and grants.
pub struct ExternalCommand {
    plugin: Arc<ExternalPlugin>,
    command: CommandSpec,
}

impl ExternalCommand {
    #[must_use]
    pub fn plugin(&self) -> &Arc<ExternalPlugin> {
        &self.plugin
    }
}

impl ExternalPlugin {
    /// One provider per declared command.
    #[must_use]
    pub fn commands(self: &Arc<Self>) -> Vec<ExternalCommand> {
        self.inner
            .manifest
            .commands
            .iter()
            .map(|command| ExternalCommand {
                plugin: Arc::clone(self),
                command: command.clone(),
            })
            .collect()
    }
}

impl Provider for ExternalCommand {
    fn info(&self) -> CommandInfo {
        let manifest = &self.plugin.inner.manifest;
        let command = &self.command;
        CommandInfo {
            id: manifest.command_id(command),
            name: command.name.clone(),
            description: if command.description.is_empty() {
                manifest.description.clone()
            } else {
                command.description.clone()
            },
            aliases: command.aliases.clone(),
            argument_mode: command.argument_mode,
            icon: Some(Icon::Glyph(
                command
                    .icon
                    .clone()
                    .or_else(|| manifest.icon.clone())
                    .unwrap_or_else(|| command.name.chars().take(1).collect()),
            )),
        }
    }

    fn query(&self, text: &str, cx: &QueryContext) {
        self.plugin.query(&self.command.id, text, cx);
    }

    fn invoke(&self, item_id: &str, action_id: &str) -> ActionOutcome {
        self.plugin.invoke(&self.command.id, item_id, action_id)
    }

    fn submit(&self, form_id: &str, values: &FormValues) -> FormOutcome {
        self.plugin.submit(&self.command.id, form_id, values)
    }
}

impl Inner {
    /// Returns the running connection, starting the process if needed. Waits
    /// out a restart backoff unless `cx` is cancelled meanwhile.
    fn connection(this: &Arc<Self>, cx: Option<&QueryContext>) -> Result<Arc<Connection>, String> {
        let wait = {
            let mut state = lock(&this.state);
            if let Some(connection) = state
                .connection
                .as_ref()
                .filter(|connection| connection.alive.load(Ordering::Acquire))
            {
                return Ok(Arc::clone(connection));
            }
            if state.retired {
                return Err(format!("{} was disabled or removed", this.manifest.name));
            }
            let now = Instant::now();
            if let Some(until) = state.open_until {
                if now < until {
                    return Err(format!(
                        "{} is disabled for {} s after repeated crashes",
                        this.manifest.name,
                        (until - now).as_secs() + 1
                    ));
                }
                state.open_until = None;
            }
            state.next_start.map(|at| at.saturating_duration_since(now))
        };
        if let Some(mut wait) = wait.filter(|wait| !wait.is_zero()) {
            // Sleep in slices so a newer query does not wait behind this one.
            while !wait.is_zero() {
                if cx.is_some_and(QueryContext::is_cancelled) {
                    return Err("cancelled".to_owned());
                }
                let slice = wait.min(Duration::from_millis(100));
                thread::sleep(slice);
                wait -= slice;
            }
        }

        let mut state = lock(&this.state);
        if let Some(connection) = state
            .connection
            .as_ref()
            .filter(|connection| connection.alive.load(Ordering::Acquire))
        {
            return Ok(Arc::clone(connection));
        }
        match Self::start(this) {
            Ok(connection) => {
                state.connection = Some(Arc::clone(&connection));
                state.next_start = None;
                Ok(connection)
            }
            Err(error) => {
                let message = format!("{} failed to start: {error}", this.manifest.name);
                Self::record_error(&mut state, &message);
                Self::record_crash(&this.manifest.id, &mut state);
                Err(message)
            }
        }
    }

    fn start(this: &Arc<Self>) -> Result<Arc<Connection>, String> {
        let mut command = sandbox::command(
            &this.config.sandbox,
            &this.manifest.id,
            &this.dir,
            &this.executable,
            &this.granted,
        )?;
        command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = sandbox::spawn(command).map_err(|error| error.to_string())?;
        let (Some(stdin), Some(stdout), Some(stderr)) =
            (child.stdin.take(), child.stdout.take(), child.stderr.take())
        else {
            let _ = child.kill();
            return Err("missing stdio pipes".to_owned());
        };
        let id = this.manifest.id.clone();
        info!(plugin = %id, pid = child.id(), "plugin started");

        let log_id = id.clone();
        thread::Builder::new()
            .name(format!("plugin-{id}-stderr"))
            .spawn(move || {
                for line in BufReader::new(stderr).split(b'\n').map_while(Result::ok) {
                    let line = String::from_utf8_lossy(&line[..line.len().min(MAX_LOG_LINE)]);
                    info!(target: "askoala::plugin", plugin = %log_id, "{line}");
                }
            })
            .map_err(|error| error.to_string())?;

        let connection = Arc::new(Connection {
            stdin: Mutex::new(stdin),
            child: Mutex::new(child),
            pending: Mutex::default(),
            next_id: AtomicU64::new(1),
            active: Mutex::default(),
            alive: AtomicBool::new(true),
            live_settings: AtomicBool::new(false),
        });
        let reader_connection = Arc::clone(&connection);
        let reader_inner = Arc::clone(this);
        thread::Builder::new()
            .name(format!("plugin-{id}-reader"))
            .spawn(move || reader_inner.read_loop(&reader_connection, stdout))
            .map_err(|error| error.to_string())?;

        let granted = this.granted.clone();
        let result = connection
            .request(
                method::INITIALIZE,
                InitializeParams {
                    protocol_version: PROTOCOL_VERSION,
                    host_version: this.config.host_version.clone(),
                    command_id: id,
                    capabilities: granted,
                    settings: this
                        .settings
                        .values(&this.manifest, this.config.secrets.as_ref()),
                },
                INITIALIZE_TIMEOUT,
            )
            .and_then(params::<InitializeResult>);
        match result {
            Ok(init) if init.protocol_version == PROTOCOL_VERSION => {
                connection
                    .live_settings
                    .store(init.live_settings, Ordering::Release);
                Ok(connection)
            }
            Ok(init) => {
                connection.terminate();
                Err(format!(
                    "plugin speaks protocol {}, host speaks {PROTOCOL_VERSION}",
                    init.protocol_version
                ))
            }
            Err(error) => {
                connection.terminate();
                Err(error.message)
            }
        }
    }

    fn read_loop(&self, connection: &Arc<Connection>, stdout: std::process::ChildStdout) {
        let mut reader = BufReader::new(stdout);
        let reason = loop {
            let body = match read_frame(&mut reader) {
                Ok(body) => body,
                Err(FrameError::Closed) => break "exited".to_owned(),
                Err(error) => break format!("protocol error: {error}"),
            };
            match Message::decode(&body) {
                Ok(message) => self.handle(connection, message),
                Err(error) => break format!("sent invalid JSON-RPC: {error}"),
            }
        };
        self.disconnect(connection, &reason);
    }

    fn handle(&self, connection: &Arc<Connection>, message: Incoming) {
        match message {
            Incoming::Notification {
                method,
                params: value,
            } if method == method::RENDER => {
                let Ok(render) = params::<RenderParams>(value) else {
                    warn!(plugin = %self.manifest.id, "ignoring malformed render");
                    return;
                };
                let active = lock(&connection.active).clone();
                // Renders for anything but the current query are stale.
                let Some(cx) = active.filter(|cx| cx.query_id() == render.query_id) else {
                    return;
                };
                match render.view.as_ref().map(check_view).transpose() {
                    Ok(_) => cx.send(
                        render.view.map(|view| self.with_settings_action(view)),
                        render.status,
                    ),
                    Err(limit) => cx.send(
                        None,
                        Status::Error(format!(
                            "{} sent an oversized view: {limit}",
                            self.manifest.name
                        )),
                    ),
                };
            }
            Incoming::Notification { .. } => {}
            Incoming::Request {
                id,
                method,
                params: value,
            } => {
                if method != method::HOST_CALL {
                    connection.send(&Message::response(
                        id,
                        Err(RpcError::new(
                            error_code::METHOD_NOT_FOUND,
                            format!("host has no method {method}"),
                        )),
                    ));
                    return;
                }
                let call = match params::<HostCallParams>(value) {
                    Ok(call) => call,
                    Err(error) => {
                        connection.send(&Message::response(id, Err(error)));
                        return;
                    }
                };
                if !self.granted.contains(&call.capability) {
                    warn!(plugin = %self.manifest.id, capability = %call.capability, "denied host call");
                    connection.send(&Message::response(
                        id,
                        Err(RpcError::new(
                            error_code::CAPABILITY_DENIED,
                            format!("capability {} is not granted", call.capability),
                        )),
                    ));
                    return;
                }
                if call.capability == capability::STORAGE {
                    let result = self.storage.call(&call.method, &call.params);
                    connection.send(&Message::response(id, result));
                    return;
                }
                let Some(services) = self.config.services.clone() else {
                    connection.send(&Message::response(
                        id,
                        Err(RpcError::new(
                            error_code::METHOD_NOT_FOUND,
                            format!("capability {} is not implemented", call.capability),
                        )),
                    ));
                    return;
                };
                // Run non-storage capabilities (e.g. AI / clipboard) off the
                // stdout reader thread so the plugin can keep rendering while
                // the call is in flight.
                let connection = Arc::clone(connection);
                let spawned = thread::Builder::new()
                    .name(format!("askoala-host-{}", call.capability))
                    .spawn(move || {
                        let result = services.call(&call.capability, &call.method, &call.params);
                        connection.send(&Message::response(id, result));
                    });
                if let Err(error) = spawned {
                    warn!(%error, "failed to spawn host/call worker");
                }
            }
            Incoming::Response { id, result } => {
                if let Some(sender) = lock(&connection.pending).remove(&id) {
                    let _ = sender.send(result);
                }
            }
        }
    }

    fn disconnect(&self, connection: &Arc<Connection>, reason: &str) {
        let was_alive = connection.alive.swap(false, Ordering::AcqRel);
        connection.terminate();
        for (_, sender) in lock(&connection.pending).drain() {
            let _ = sender.send(Err(RpcError::new(
                error_code::UNAVAILABLE,
                format!("plugin {reason}"),
            )));
        }
        if let Some(cx) = lock(&connection.active).take() {
            cx.send(
                None,
                Status::Error(format!("{} {reason}", self.manifest.name)),
            );
        }
        if !was_alive {
            return;
        }
        warn!(plugin = %self.manifest.id, reason, "plugin stopped");
        let mut state = lock(&self.state);
        if state
            .connection
            .as_ref()
            .is_some_and(|current| Arc::ptr_eq(current, connection))
        {
            state.connection = None;
            Self::record_error(&mut state, &format!("{} {reason}", self.manifest.name));
            Self::record_crash(&self.manifest.id, &mut state);
        }
    }

    fn with_settings_action(&self, mut view: View) -> View {
        if self.manifest.settings.is_empty() {
            return view;
        }
        let action = || {
            Action::form(
                SETTINGS_ACTION,
                "Plugin Settings…",
                self.settings
                    .form(&self.manifest, self.config.secrets.as_ref()),
            )
        };
        let add = |actions: &mut Vec<Action>| {
            if actions.len() < MAX_ACTIONS && !actions.iter().any(|a| a.id == SETTINGS_ACTION) {
                actions.push(action());
            }
        };
        match &mut view {
            View::List(list) => list
                .items
                .iter_mut()
                .for_each(|item| add(&mut item.actions)),
            View::Detail(detail) => add(&mut detail.actions),
        }
        view
    }

    fn record_error(state: &mut State, message: &str) {
        if state.errors.len() == RECENT_ERRORS {
            state.errors.remove(0);
        }
        state.errors.push((SystemTime::now(), message.to_owned()));
    }

    fn record_crash(id: &str, state: &mut State) {
        let now = Instant::now();
        state
            .crashes
            .retain(|at| now.duration_since(*at) < CRASH_WINDOW);
        state.crashes.push(now);
        if state.crashes.len() >= CRASH_LIMIT {
            warn!(
                plugin = id,
                "plugin crashed {CRASH_LIMIT} times in a minute; disabling it"
            );
            state.crashes.clear();
            state.open_until = Some(now + CRASH_WINDOW);
            state.next_start = None;
            return;
        }
        let exponent = u32::try_from(state.crashes.len() - 1).unwrap_or(u32::MAX);
        let backoff = Duration::from_secs(1)
            .checked_mul(2_u32.saturating_pow(exponent))
            .unwrap_or(MAX_BACKOFF)
            .min(MAX_BACKOFF);
        state.next_start = Some(now + backoff);
    }
}

impl Connection {
    fn send(&self, message: &Message) -> bool {
        let written = write_frame(&mut *lock(&self.stdin), &message.encode());
        if written.is_err() {
            self.alive.store(false, Ordering::Release);
        }
        written.is_ok()
    }

    fn notify(&self, method: &str, params: impl serde::Serialize) {
        self.send(&Message::notification(method, params));
    }

    fn request(
        &self,
        method: &str,
        params: impl serde::Serialize,
        timeout: Duration,
    ) -> Result<Value, RpcError> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (sender, receiver) = mpsc::channel();
        lock(&self.pending).insert(id, sender);
        if !self.send(&Message::request(id, method, params)) {
            lock(&self.pending).remove(&id);
            return Err(RpcError::new(
                error_code::UNAVAILABLE,
                "plugin is not running",
            ));
        }
        match receiver.recv_timeout(timeout) {
            Ok(result) => result,
            Err(RecvTimeoutError::Timeout) => {
                lock(&self.pending).remove(&id);
                Err(RpcError::new(
                    error_code::UNAVAILABLE,
                    format!(
                        "plugin did not answer {method} within {} s",
                        timeout.as_secs()
                    ),
                ))
            }
            Err(RecvTimeoutError::Disconnected) => {
                Err(RpcError::new(error_code::UNAVAILABLE, "plugin went away"))
            }
        }
    }

    fn terminate(&self) {
        self.alive.store(false, Ordering::Release);
        let mut child = lock(&self.child);
        let _ = child.kill();
        let _ = child.wait();
    }
}

fn outcome(outcome: InvokeOutcome) -> ActionOutcome {
    match outcome {
        InvokeOutcome::Close => ActionOutcome::CloseWindow,
        InvokeOutcome::KeepOpen => ActionOutcome::KeepOpen,
        InvokeOutcome::Refresh => ActionOutcome::Refresh,
    }
}

/// Plugin state stays usable after a panic elsewhere; poisoning is ignored.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}
