mod broker;
mod cli;
mod dbus;
mod doctor;

use std::{
    cell::RefCell,
    process::ExitCode,
    rc::Rc,
    sync::Arc,
    time::{Duration, Instant},
};

use anyhow::{Context as _, Result};
use askoala_core::{
    AppConfig, AppPaths, AppearanceMode, CommandRequest, Database, WindowStep, plan_window,
    provider::{Provider, ProviderSet},
};
use askoala_launch::{AppActivator, LaunchConfig, LaunchProvider};
use askoala_platform_linux::{
    APP_LAUNCH_CAPABILITY, GNOME_SUPERVISOR, GnomeExtension, LAUNCHER_SUPERVISOR_CAPABILITY,
    SUPERVISOR_ENV, WINDOW_STYLE_CAPABILITY, watch_extension,
};
use askoala_plugin_runtime::RuntimeConfig;
use askoala_ui::{APP_ID, LauncherEvent, LauncherOptions, LauncherView, open_launcher_window};
use clap::Parser;
use futures::StreamExt;
use gpui::{App, Application, AsyncApp, SharedString, Subscription, Timer, WindowHandle};
use tracing::{error, info, warn};
use tracing_subscriber::EnvFilter;

use broker::{CommandBroker, CommandEnvelope, CommandResponse, DaemonEvent};
use cli::{Cli, Operation};

const EXIT_RUNTIME_ERROR: u8 = 10;
const EXIT_REQUEST_REJECTED: u8 = 11;
/// How long an unsupervised daemon waits for the supervised one to replace it.
const HANDOFF_TIMEOUT: Duration = Duration::from_secs(10);
pub(crate) const REQUEST_TIMEOUT: Duration = Duration::from_secs(5);

fn main() -> ExitCode {
    init_tracing();
    match run(Cli::parse()) {
        Ok(code) => code,
        Err(error) => {
            error!(error = ?error, "askoala command failed");
            eprintln!("askoala: {error:#}");
            ExitCode::from(EXIT_RUNTIME_ERROR)
        }
    }
}

fn run(cli: Cli) -> Result<ExitCode> {
    match cli.operation()? {
        Operation::Daemon => run_daemon(),
        Operation::Doctor => doctor::run().map(|()| ExitCode::SUCCESS),
        Operation::Request(request) => {
            let response = dbus::send_request_with_activation(&request)?;
            if response.accepted {
                Ok(ExitCode::SUCCESS)
            } else {
                eprintln!("askoala: {}", response.message);
                Ok(ExitCode::from(EXIT_REQUEST_REJECTED))
            }
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct DaemonOptions {
    hide_on_focus_loss: bool,
    restore_query: Duration,
    appearance: AppearanceMode,
    /// Started by the GNOME extension, which keeps the window out of the
    /// window list. Only such a daemon may replace another one.
    supervised: bool,
}

fn run_daemon() -> Result<ExitCode> {
    let paths = AppPaths::discover().context("failed to initialize XDG paths")?;
    let config = AppConfig::load_or_create(&paths).context("failed to load configuration")?;
    let database = Database::open(&paths).context("failed to initialize database")?;
    info!(
        schema_version = database.schema_version(),
        "application state initialized"
    );
    let options = DaemonOptions {
        hide_on_focus_loss: config.window.hide_on_focus_loss,
        restore_query: Duration::from_secs(config.window.restore_query_seconds),
        appearance: config.appearance.mode,
        supervised: std::env::var(SUPERVISOR_ENV).is_ok_and(|value| value == GNOME_SUPERVISOR),
    };

    let providers = Arc::new(load_providers(&paths));

    let (broker, mut events) = CommandBroker::new();
    dbus::start_server(options.supervised, broker.clone())?;
    let watcher = broker.clone();
    watch_extension(move || watcher.notify(DaemonEvent::ExtensionAppeared));
    info!(supervised = options.supervised, "daemon ready");

    Application::new().run(move |cx: &mut App| {
        askoala_ui::init(cx);
        let daemon = Rc::new(RefCell::new(Daemon::new(options, providers)));
        Daemon::attach_extension(&daemon, cx);
        cx.spawn(async move |cx| {
            while let Some(event) = events.next().await {
                let daemon = daemon.clone();
                let handled = cx.update(|cx| match event {
                    DaemonEvent::Command(command) => Daemon::handle(&daemon, command, cx),
                    DaemonEvent::ExtensionAppeared => Daemon::attach_extension(&daemon, cx),
                });
                if handled.is_err() {
                    break;
                }
            }
        })
        .detach();
    });

    info!("daemon stopped");
    Ok(ExitCode::SUCCESS)
}

/// GPUI-thread state. At most one launcher window exists: hiding destroys it
/// so the compositor forgets it, and showing opens a new one, which GNOME
/// focuses without an activation token (docs/design.md section 4.3).
struct Daemon {
    options: DaemonOptions,
    window: Option<OpenWindow>,
    /// Input of the last dismissed window and when it was dismissed; restored
    /// if the next show comes within `restore_query`.
    saved_query: Option<(SharedString, Instant)>,
    /// The GNOME extension blurs behind new windows.
    blurred: bool,
    /// Requests are deferred while the supervised daemon takes over.
    handing_off: bool,
    /// Fake built-ins (until P4) plus discovered external plugins.
    providers: Arc<ProviderSet>,
}

struct OpenWindow {
    handle: WindowHandle<LauncherView>,
    _events: Subscription,
}

type SharedDaemon = Rc<RefCell<Daemon>>;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum CloseReason {
    /// An action ran (app launched, text copied).
    ActionDone,
    /// Escape, focus loss or a hide request.
    Dismissed,
}

impl Daemon {
    fn new(options: DaemonOptions, providers: Arc<ProviderSet>) -> Self {
        Self {
            options,
            window: None,
            saved_query: None,
            blurred: false,
            handing_off: false,
            providers,
        }
    }

    fn handle(daemon: &SharedDaemon, command: CommandEnvelope, cx: &mut App) {
        if daemon.borrow().handing_off {
            command.respond(CommandResponse::restart_required(
                "handing over to the GNOME-supervised daemon",
            ));
            return;
        }
        let handle = daemon.borrow().window.as_ref().map(|window| window.handle);
        let response = match plan_window(command.request.action, handle.is_some()) {
            WindowStep::Open => match Self::open(daemon, &command.request, cx) {
                Ok(()) => CommandResponse::accepted("visible"),
                Err(error) => {
                    error!(error = ?error, "failed to open launcher window");
                    CommandResponse::rejected(format!("failed to open window: {error:#}"))
                }
            },
            WindowStep::Refocus => {
                let request = command.request.clone();
                let updated = handle.map(|handle| {
                    handle.update(cx, |view, window, cx| {
                        view.apply_request(&request, cx);
                        view.focus(window, cx);
                        window.activate_window();
                    })
                });
                if let Some(Ok(())) = updated {
                    CommandResponse::accepted("visible")
                } else {
                    // The window vanished underneath us; forget it and retry.
                    daemon.borrow_mut().window = None;
                    return Self::handle(daemon, command, cx);
                }
            }
            WindowStep::Close => {
                Self::close(daemon, CloseReason::Dismissed, cx);
                CommandResponse::accepted("hidden")
            }
            WindowStep::Nothing => CommandResponse::accepted("hidden"),
        };
        command.respond(response);
    }

    fn open(daemon: &SharedDaemon, request: &CommandRequest, cx: &mut App) -> Result<()> {
        let (window_options, query) = {
            let daemon = daemon.borrow();
            let backend = if daemon.options.supervised {
                "GNOME extension supervised"
            } else {
                "unsupervised"
            };
            (
                LauncherOptions {
                    backend: backend.into(),
                    blurred: daemon.blurred,
                    hide_on_focus_loss: daemon.options.hide_on_focus_loss,
                    providers: Arc::clone(&daemon.providers),
                },
                daemon
                    .saved_query
                    .as_ref()
                    .filter(|(_, at)| at.elapsed() < daemon.options.restore_query)
                    .map(|(query, _)| query.clone())
                    .unwrap_or_default(),
            )
        };
        let handle = open_launcher_window(cx, window_options, query, request)?;
        let view = handle
            .entity(cx)
            .context("launcher window closed while opening")?;
        let weak = Rc::downgrade(daemon);
        let events = cx.subscribe(&view, move |_view, event: &LauncherEvent, cx| {
            if let Some(daemon) = weak.upgrade() {
                info!(?event, "launcher window dismissed");
                let reason = if *event == LauncherEvent::ActionDone {
                    CloseReason::ActionDone
                } else {
                    CloseReason::Dismissed
                };
                Self::close(&daemon, reason, cx);
            }
        });
        daemon.borrow_mut().window = Some(OpenWindow {
            handle,
            _events: events,
        });
        Ok(())
    }

    fn close(daemon: &SharedDaemon, reason: CloseReason, cx: &mut App) {
        let Some(window) = daemon.borrow_mut().window.take() else {
            return;
        };
        let query = window
            .handle
            .update(cx, |view, window, cx| {
                let query = view.query(cx);
                window.remove_window();
                query
            })
            .unwrap_or_default();
        daemon.borrow_mut().saved_query = match reason {
            // The user finished; the next show starts fresh.
            CloseReason::ActionDone => None,
            CloseReason::Dismissed => Some((query, Instant::now())),
        };
    }

    /// Applies window styling and, for an unsupervised daemon, hands over to
    /// a supervised one. Runs at startup and whenever the extension appears.
    fn attach_extension(daemon: &SharedDaemon, cx: &mut App) {
        let extension = match GnomeExtension::connect() {
            Ok(extension) => extension,
            Err(error) => {
                info!(%error, "GNOME extension unavailable; running without it");
                daemon.borrow_mut().blurred = false;
                return;
            }
        };
        let appearance = daemon.borrow().options.appearance;
        daemon.borrow_mut().blurred = configure_windows(&extension, appearance);

        let supervised = daemon.borrow().options.supervised;
        if supervised || !extension.has_capability(LAUNCHER_SUPERVISOR_CAPABILITY) {
            return;
        }
        match extension.ensure_launcher() {
            Ok(true) => {
                info!("handing over to the daemon supervised by the GNOME extension");
                Self::close(daemon, CloseReason::Dismissed, cx);
                daemon.borrow_mut().handing_off = true;
                // Success ends this process from dbus::hold_connection.
                let weak = Rc::downgrade(daemon);
                cx.spawn(async move |_cx: &mut AsyncApp| {
                    Timer::after(HANDOFF_TIMEOUT).await;
                    if let Some(daemon) = weak.upgrade() {
                        warn!("supervised daemon did not take over; staying unsupervised");
                        daemon.borrow_mut().handing_off = false;
                    }
                })
                .detach();
            }
            Ok(false) => warn!("GNOME extension could not start a supervised daemon"),
            Err(error) => warn!(error = ?error, "failed to request a supervised daemon"),
        }
    }
}

/// Built-in providers plus external plugins found on the search path.
fn load_providers(paths: &AppPaths) -> ProviderSet {
    let demos = askoala_fake_providers::providers();
    let mut reserved: Vec<String> = demos.iter().map(|provider| provider.info().id).collect();
    reserved.push(askoala_launch::COMMAND_ID.to_owned());

    let config = RuntimeConfig {
        host_version: env!("CARGO_PKG_VERSION").to_owned(),
        data_dir: paths.data_dir.clone(),
    };
    let (plugins, discovery) = askoala_plugin_runtime::load_plugins(&config, &reserved);
    for (dir, problem) in &discovery.problems {
        warn!(dir = %dir.display(), problem, "skipping plugin");
    }
    for plugin in &discovery.plugins {
        info!(id = %plugin.manifest.id, dir = %plugin.dir.display(), "found plugin");
    }

    let mut commands: Vec<Arc<dyn Provider>> = demos;
    commands.extend(plugins);
    let launch = LaunchProvider::new(
        LaunchConfig::from_env(paths.database_file()),
        commands.iter().map(|provider| provider.info()).collect(),
    )
    .with_activator(Arc::new(ShellActivator));
    let mut providers: Vec<Arc<dyn Provider>> = vec![Arc::new(launch)];
    providers.extend(commands);
    ProviderSet::new(askoala_launch::COMMAND_ID, providers)
}

/// Opens apps through the GNOME extension when it offers `app-launch-v1`.
struct ShellActivator;

impl AppActivator for ShellActivator {
    fn activate(&self, desktop_id: &str, new_window: bool) -> Result<bool, String> {
        let Ok(extension) = GnomeExtension::connect() else {
            return Ok(false);
        };
        if !extension.has_capability(APP_LAUNCH_CAPABILITY) {
            return Ok(false);
        }
        let result = extension
            .launch_app(desktop_id, new_window)
            .map_err(|error| error.to_string())?;
        info!(desktop_id, %result, "opened application through GNOME Shell");
        Ok(result != "not-found")
    }
}

/// Tells the extension how to style new windows; returns whether blur is on.
fn configure_windows(extension: &GnomeExtension, mode: AppearanceMode) -> bool {
    if !extension.has_capability(WINDOW_STYLE_CAPABILITY) {
        if mode == AppearanceMode::Blur {
            warn!("appearance.mode is blur but the GNOME extension lacks window-style-v1");
        }
        return false;
    }
    match extension.configure_windows(APP_ID, mode.wants_blur()) {
        Ok(applied) => applied && mode.wants_blur(),
        Err(error) => {
            warn!(error = ?error, "failed to configure launcher windows");
            false
        }
    }
}

fn init_tracing() {
    let filter =
        EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("askoala=info"));
    let _ = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_target(true)
        .try_init();
}
