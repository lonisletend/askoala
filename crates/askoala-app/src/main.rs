mod broker;
mod cli;
mod dbus;
mod doctor;
mod host_services;
mod plugins;
mod settings;
mod themes;
mod updater;

use std::{
    cell::RefCell,
    process::ExitCode,
    rc::Rc,
    sync::Arc,
    time::{Duration, Instant},
};

use anyhow::{Context as _, Result};
use askoala_clip_stack::{ClipStack, Paster};
use askoala_core::{
    AppConfig, AppPaths, CommandRequest, Database, WindowAction, WindowStep, plan_window,
    provider::ProviderSet,
};
use askoala_launch::AppActivator;
use askoala_platform_linux::{
    APP_LAUNCH_CAPABILITY, CLIPBOARD_CAPABILITY, ClipboardPayload, ClipboardWatch,
    GNOME_SUPERVISOR, GnomeExtension, LAUNCHER_SUPERVISOR_CAPABILITY, PASTE_CAPABILITY,
    SELECTION_CAPABILITY, SUPERVISOR_ENV, URI_OPEN_CAPABILITY, WINDOW_FOCUS_CAPABILITY,
    WINDOW_POSITION_CAPABILITY, WINDOW_STYLE_CAPABILITY, watch_extension,
};
use askoala_ui::{APP_ID, LauncherEvent, LauncherOptions, LauncherView, open_launcher_window};
use clap::Parser;
use futures::StreamExt;
use gpui::{App, Application, AsyncApp, SharedString, Subscription, Timer, WindowHandle};
use tracing::{error, info, warn};
use tracing_subscriber::EnvFilter;

use broker::{CommandBroker, CommandEnvelope, CommandResponse, DaemonEvent};
use cli::{Cli, Operation};
use plugins::{Catalog, Platform};

const EXIT_RUNTIME_ERROR: u8 = 10;
const EXIT_REQUEST_REJECTED: u8 = 11;
/// How long an unsupervised daemon waits for the supervised one to replace it.
const HANDOFF_TIMEOUT: Duration = Duration::from_secs(10);
pub(crate) const REQUEST_TIMEOUT: Duration = Duration::from_secs(5);

fn main() -> ExitCode {
    let cli = Cli::parse();
    init_tracing(if cli.is_daemon() {
        "askoala=info"
    } else {
        "askoala=warn"
    });
    match run(cli) {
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
        Operation::Doctor { export: None } => doctor::run().map(|()| ExitCode::SUCCESS),
        Operation::Doctor { export: Some(path) } => {
            doctor::export(&path).map(|()| ExitCode::SUCCESS)
        }
        Operation::Plugin(command) => plugins::run(command).map(|()| ExitCode::SUCCESS),
        Operation::Update { check } => run_update(check),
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

fn run_update(check_only: bool) -> Result<ExitCode> {
    let paths = AppPaths::discover().context("failed to initialize XDG paths")?;
    let monitor = updater::UpdateMonitor::new(paths);
    let outcome = monitor.check_now().map_err(anyhow::Error::msg)?;
    match outcome {
        updater::CheckOutcome::UpToDate => {
            println!("Askoala v{} is up to date.", updater::CURRENT_VERSION);
            Ok(ExitCode::SUCCESS)
        }
        updater::CheckOutcome::NoReleases => {
            println!(
                "No published GitHub Releases yet (installed v{}).",
                updater::CURRENT_VERSION
            );
            Ok(ExitCode::SUCCESS)
        }
        updater::CheckOutcome::Available(release) => {
            println!(
                "Update available: {} (installed v{})",
                release.tag,
                updater::CURRENT_VERSION
            );
            println!("Release page: {}", release.html_url);
            if check_only {
                return Ok(ExitCode::SUCCESS);
            }
            if updater::detect_install_kind() == updater::InstallKind::SystemPackage {
                if let Some(rpm_url) = &release.rpm_url {
                    println!("RPM package: {rpm_url}");
                }
                println!(
                    "System package detected; download the RPM above or upgrade with `sudo dnf upgrade`."
                );
                return Ok(ExitCode::SUCCESS);
            }
            println!("Downloading and verifying {}…", release.tag);
            let message = updater::install_release(&release, true).map_err(anyhow::Error::msg)?;
            println!("{message}");
            Ok(ExitCode::SUCCESS)
        }
    }
}

#[derive(Clone, Copy, Debug)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "independent boolean daemon flags"
)]
struct DaemonOptions {
    hide_on_focus_loss: bool,
    restore_query: Duration,
    vertical_position: u8,
    compact_mode: bool,
    /// Started by the GNOME extension, which keeps the window out of the
    /// window list. Only such a daemon may replace another one.
    supervised: bool,
    /// config.toml failed to parse; defaults are in use.
    config_invalid: bool,
}

fn run_daemon() -> Result<ExitCode> {
    let paths = AppPaths::discover().context("failed to initialize XDG paths")?;
    // A typo in config.toml must not take the launcher down: exiting here
    // would make the GNOME extension give up after five quick restarts.
    let (config, config_error) = AppConfig::load_or_default(&paths);
    if let Some(error) = &config_error {
        error!(%error, "invalid configuration; using defaults until it is fixed");
    }
    let database = Database::open(&paths).context("failed to initialize database")?;
    info!(
        schema_version = database.schema_version(),
        "application state initialized"
    );
    let options = DaemonOptions {
        hide_on_focus_loss: config.window.hide_on_focus_loss,
        restore_query: Duration::from_secs(config.window.restore_query_seconds),
        vertical_position: config.window.vertical_position,
        compact_mode: config.window.compact_mode,
        supervised: std::env::var(SUPERVISOR_ENV).is_ok_and(|value| value == GNOME_SUPERVISOR),
        config_invalid: config_error.is_some(),
    };

    let (broker, mut events) = CommandBroker::new();
    let updater = Arc::new(updater::UpdateMonitor::new(paths.clone()));
    updater.spawn_background_check(config.updates.auto_check);
    let redraw = broker.clone();
    let theme_state = themes::ThemeState::new(&paths, &config.appearance.theme, move || {
        redraw.notify(DaemonEvent::ThemeChanged);
    });
    let changed = broker.clone();
    let catalog = Arc::new(Catalog::new(
        &paths,
        &config.clipboard,
        &config.plugins,
        Platform {
            activator: Arc::new(ShellActivator),
            paster: Arc::new(ShellPaster),
            text_paster: Arc::new(ShellPaster),
            opener: Arc::new(ShellOpener),
            themes: Arc::clone(&theme_state),
            settings: {
                let events = broker.clone();
                Arc::new(settings::SettingsProvider::new(
                    &paths,
                    Arc::clone(&updater),
                    Arc::new(move |event| {
                        events.notify(match event {
                            settings::SettingsEvent::ConfigChanged => DaemonEvent::ConfigChanged,
                            settings::SettingsEvent::Restart => DaemonEvent::Restart,
                        });
                    }),
                ))
            },
        },
        Arc::new(move || changed.notify(DaemonEvent::PluginsChanged)),
    ));
    // Always listening: Record Clipboard History can be switched on later.
    let clipboard = start_clipboard_watch(Arc::clone(catalog.clip_stack()));

    dbus::start_server(options.supervised, broker.clone())?;
    let watcher = broker.clone();
    watch_extension(move || watcher.notify(DaemonEvent::ExtensionAppeared));
    let contrast = Arc::clone(&theme_state);
    askoala_platform_linux::watch_high_contrast(move |enabled| contrast.set_high_contrast(enabled));
    let style = Arc::clone(&theme_state);
    askoala_platform_linux::watch_dark_style(move |dark| style.set_prefers_dark(dark));
    info!(supervised = options.supervised, "daemon ready");

    Application::new().run(move |cx: &mut App| {
        askoala_ui::init(cx);
        let daemon = Rc::new(RefCell::new(Daemon::new(
            options,
            catalog,
            clipboard,
            theme_state,
            updater,
            paths,
        )));
        Daemon::attach_extension(&daemon, cx);
        cx.spawn(async move |cx| {
            while let Some(event) = events.next().await {
                let daemon = daemon.clone();
                let handled = cx.update(|cx| match event {
                    DaemonEvent::Command(command) => Daemon::handle(&daemon, command, cx),
                    DaemonEvent::ExtensionAppeared => Daemon::attach_extension(&daemon, cx),
                    DaemonEvent::PluginsChanged => daemon.borrow_mut().reload_plugins(),
                    DaemonEvent::ThemeChanged => cx.refresh_windows(),
                    DaemonEvent::ConfigChanged => Daemon::reload_config(&daemon, cx),
                    DaemonEvent::Restart => {
                        info!("restarting on request");
                        cx.quit();
                    }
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
    /// Requests are deferred while the supervised daemon takes over.
    handing_off: bool,
    /// Built-in commands and enabled plugins; rebuilt when plugins change.
    /// An open window keeps the set it was opened with.
    providers: Arc<ProviderSet>,
    catalog: Arc<Catalog>,
    /// Receives copies from the extension; `None` when recording is off.
    clipboard: Option<ClipboardWatch>,
    themes: Arc<themes::ThemeState>,
    updater: Arc<updater::UpdateMonitor>,
    paths: AppPaths,
    /// Modification time of `config.toml` when it was last applied.
    config_modified: Option<std::time::SystemTime>,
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
    fn new(
        options: DaemonOptions,
        catalog: Arc<Catalog>,
        clipboard: Option<ClipboardWatch>,
        themes: Arc<themes::ThemeState>,
        updater: Arc<updater::UpdateMonitor>,
        paths: AppPaths,
    ) -> Self {
        Self {
            options,
            window: None,
            saved_query: None,
            handing_off: false,
            providers: catalog.provider_set(),
            catalog,
            clipboard,
            themes,
            updater,
            config_modified: config_modified(&paths),
            paths,
        }
    }

    fn reload_plugins(&mut self) {
        self.catalog.reload();
        self.providers = self.catalog.provider_set();
        info!(
            commands = self.providers.registry().commands().len(),
            "plugins reloaded"
        );
    }

    fn apply_selection(daemon: &SharedDaemon, request: &mut CommandRequest) {
        let Ok(extension) = GnomeExtension::connect() else {
            warn!("--selection requested but GNOME extension is unavailable");
            return;
        };
        if !extension.has_capability(SELECTION_CAPABILITY) {
            warn!("--selection requested but GNOME extension lacks {SELECTION_CAPABILITY}");
            return;
        }
        let (text, source) = match extension.selection() {
            Ok(pair) => pair,
            Err(error) => {
                warn!(%error, "failed to read active selection");
                return;
            }
        };
        if text.trim().is_empty() {
            return;
        }
        let origin = match source.as_str() {
            "selection" => "Selected text",
            "clipboard" => "Clipboard",
            _ => "Input",
        };
        if request.plugin.as_deref() == Some(askoala_ai::TRANSLATE_COMMAND_ID) {
            daemon
                .borrow()
                .catalog
                .ai()
                .translate()
                .trigger_auto_translate(&text, origin);
        }
        request.query = Some(text);
    }

    fn handle(daemon: &SharedDaemon, mut command: CommandEnvelope, cx: &mut App) {
        if daemon.borrow().handing_off {
            command.respond(CommandResponse::restart_required(
                "handing over to the GNOME-supervised daemon",
            ));
            return;
        }
        let handle = daemon.borrow().window.as_ref().map(|window| window.handle);
        let mut step = plan_window(command.request.action, handle.is_some());
        // If a form is open in the background (user switched away to copy text),
        // pressing the toggle shortcut brings the form back instead of closing it.
        if step == WindowStep::Close
            && command.request.action == WindowAction::Toggle
            && let Some(window_handle) = handle
            && window_handle
                .update(cx, |view, window, _| {
                    view.has_open_form() && !window.is_window_active()
                })
                .unwrap_or(false)
        {
            step = WindowStep::Refocus;
        }
        if command.request.use_selection && matches!(step, WindowStep::Open | WindowStep::Refocus) {
            Self::apply_selection(daemon, &mut command.request);
            // Only read selection once even if Refocus retries into Open.
            command.request.use_selection = false;
        }
        let response = match step {
            WindowStep::Open => match Self::open(daemon, &command.request, cx) {
                Ok(()) => {
                    tracing::debug!(
                        elapsed_us = command.received.elapsed().as_micros(),
                        "launcher window opened"
                    );
                    CommandResponse::accepted("visible")
                }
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
                    if let Ok(extension) = GnomeExtension::connect()
                        && extension.has_capability(WINDOW_FOCUS_CAPABILITY)
                    {
                        let _ = extension.focus_window(APP_ID);
                    }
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

    /// Applies `config.toml` again; settings marked "after restart" (plugin
    /// limits and sandbox) stay as they were until the next start.
    fn reload_config(daemon: &SharedDaemon, cx: &mut App) {
        let (config, error) = AppConfig::load_or_default(&daemon.borrow().paths);
        if let Some(error) = &error {
            warn!(%error, "invalid configuration; using defaults until it is fixed");
        }
        let (position_changed, open_handle, compact_mode) = {
            let mut state = daemon.borrow_mut();
            state.config_modified = config_modified(&state.paths);
            let options = &mut state.options;
            options.hide_on_focus_loss = config.window.hide_on_focus_loss;
            options.restore_query = Duration::from_secs(config.window.restore_query_seconds);
            let changed = options.vertical_position != config.window.vertical_position;
            options.vertical_position = config.window.vertical_position;
            options.compact_mode = config.window.compact_mode;
            options.config_invalid = error.is_some();
            state.themes.set_configured(&config.appearance.theme);
            state
                .catalog
                .clip_stack()
                .set_config(plugins::clip_config(&config.clipboard));
            state
                .updater
                .spawn_background_check(config.updates.auto_check);
            (
                changed,
                state.window.as_ref().map(|window| window.handle),
                config.window.compact_mode,
            )
        };
        if let Some(handle) = open_handle {
            let _ = handle.update(cx, |view, _window, cx| {
                view.set_compact_mode(compact_mode, cx);
            });
        }
        if position_changed && let Ok(extension) = GnomeExtension::connect() {
            let position = daemon.borrow().options.vertical_position;
            sync_window_position(&extension, position);
        }
        info!("configuration reloaded");
    }

    fn open(daemon: &SharedDaemon, request: &CommandRequest, cx: &mut App) -> Result<()> {
        // Hand edits to config.toml apply on the next show.
        let stale = {
            let state = daemon.borrow();
            config_modified(&state.paths) != state.config_modified
        };
        if stale {
            Self::reload_config(daemon, cx);
        }
        let (window_options, query) = {
            let daemon = daemon.borrow();
            // Picks up edits to custom theme files.
            daemon.themes.apply();
            // The footer is the one place a user always sees.
            let backend = if daemon.options.config_invalid {
                "config.toml is invalid, using defaults; run askoala doctor".to_owned()
            } else if let Some(error) = daemon.themes.error() {
                format!("Theme problem, using a fallback: {error}")
            } else if let Some(release) = daemon.updater.available() {
                format!("Update available: {} — open Settings", release.tag)
            } else if daemon.options.supervised {
                "GNOME extension supervised".to_owned()
            } else {
                "unsupervised".to_owned()
            };
            (
                LauncherOptions {
                    backend: backend.into(),
                    hide_on_focus_loss: daemon.options.hide_on_focus_loss,
                    compact_mode: daemon.options.compact_mode,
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

    /// Subscribes to copies; the extension accepts only the daemon it
    /// supervises, so an unsupervised one keeps a read-only history.
    fn watch_clipboard(&self, extension: &GnomeExtension) {
        let clip_stack = self.catalog.clip_stack();
        let Some(watch) = &self.clipboard else {
            clip_stack.set_watching(false);
            return;
        };
        if !extension.has_capability(CLIPBOARD_CAPABILITY) {
            info!("GNOME extension lacks clipboard-v1; clipboard history is not recorded");
            clip_stack.set_watching(false);
            return;
        }
        let watching = match watch.register() {
            Ok(true) => {
                info!("recording clipboard history");
                true
            }
            Ok(false) => {
                info!("GNOME extension sends copies only to its supervised daemon");
                false
            }
            Err(error) => {
                warn!(error = ?error, "cannot subscribe to clipboard changes");
                false
            }
        };
        clip_stack.set_watching(watching);
    }

    /// Applies window styling and, for an unsupervised daemon, hands over to
    /// a supervised one. Runs at startup and whenever the extension appears.
    fn attach_extension(daemon: &SharedDaemon, cx: &mut App) {
        let extension = match GnomeExtension::connect() {
            Ok(extension) => extension,
            Err(error) => {
                info!(%error, "GNOME extension unavailable; running without it");
                daemon.borrow().catalog.clip_stack().set_watching(false);
                return;
            }
        };
        let position = daemon.borrow().options.vertical_position;
        configure_windows(&extension, position);
        daemon.borrow().watch_clipboard(&extension);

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

fn config_modified(paths: &AppPaths) -> Option<std::time::SystemTime> {
    std::fs::metadata(paths.config_file())
        .and_then(|meta| meta.modified())
        .ok()
}

fn start_clipboard_watch(clip_stack: Arc<ClipStack>) -> Option<ClipboardWatch> {
    ClipboardWatch::start(move |event| {
        let recorded = match &event.payload {
            ClipboardPayload::Text(text) => {
                clip_stack.record(text, &event.source_app, event.secret)
            }
            ClipboardPayload::Image { mime, data } => {
                clip_stack.record_image(mime, data, &event.source_app, event.secret)
            }
        };
        tracing::debug!(?recorded, source = %event.source_app, "clipboard changed");
    })
    .inspect_err(|error| warn!(%error, "clipboard watcher unavailable"))
    .ok()
}

/// Opens links through the GNOME extension (`uri-open-v1`), which focuses
/// the browser; falls back to `gio open`.
struct ShellOpener;

impl askoala_quicklinks::UriOpener for ShellOpener {
    fn open(&self, uri: &str) -> Result<(), String> {
        let opened = GnomeExtension::connect()
            .ok()
            .filter(|extension| extension.has_capability(URI_OPEN_CAPABILITY))
            .and_then(|extension| {
                extension
                    .open_uri(uri)
                    .inspect_err(|error| warn!(%error, "shell could not open the link"))
                    .ok()
            });
        match opened.as_deref() {
            Some("opened") => Ok(()),
            _ => askoala_quicklinks::GioOpener.open(uri),
        }
    }
}

impl askoala_ai::TextPaster for ShellPaster {
    fn target(&self) -> Option<String> {
        <Self as Paster>::target(self)
    }

    fn paste(&self, text: &str) -> Result<bool, String> {
        <Self as Paster>::paste(self, text)
    }
}

/// Pastes through the GNOME extension when it offers `paste-v1`.
struct ShellPaster;

impl Paster for ShellPaster {
    fn target(&self) -> Option<String> {
        let extension = GnomeExtension::connect().ok()?;
        if !extension.has_capability(PASTE_CAPABILITY) {
            return None;
        }
        extension
            .paste_target()
            .ok()
            .filter(|name| !name.is_empty())
    }

    fn paste(&self, text: &str) -> Result<bool, String> {
        let extension = GnomeExtension::connect().map_err(|error| error.to_string())?;
        let result = extension.paste(text).map_err(|error| error.to_string())?;
        info!(%result, "pasting through GNOME Shell");
        Ok(result == "scheduled")
    }

    fn copy_image(&self, mime: &str, data: &[u8]) -> Result<(), String> {
        let extension = GnomeExtension::connect().map_err(|error| error.to_string())?;
        if extension
            .copy_image(mime, data)
            .map_err(|error| error.to_string())?
        {
            Ok(())
        } else {
            Err("GNOME Shell refused to copy the image".to_owned())
        }
    }

    fn paste_image(&self, mime: &str, data: &[u8]) -> Result<bool, String> {
        let extension = GnomeExtension::connect().map_err(|error| error.to_string())?;
        let result = extension
            .paste_image(mime, data)
            .map_err(|error| error.to_string())?;
        info!(%result, "pasting image through GNOME Shell");
        Ok(result == "scheduled")
    }
}

/// Tells the extension which `app_id` windows to center on the current monitor.
fn configure_windows(extension: &GnomeExtension, vertical_position: u8) {
    if !extension.has_capability(WINDOW_STYLE_CAPABILITY) {
        return;
    }
    if let Err(error) = extension.configure_windows(APP_ID, false) {
        warn!(error = ?error, "failed to configure launcher windows");
    }
    sync_window_position(extension, vertical_position);
}

fn sync_window_position(extension: &GnomeExtension, vertical_position: u8) {
    if !extension.has_capability(WINDOW_POSITION_CAPABILITY) {
        return;
    }
    let percent = u32::from(vertical_position.clamp(0, 100));
    if let Err(error) = extension.set_window_position(percent) {
        warn!(error = ?error, "failed to set launcher window position");
    }
}

/// `RUST_LOG` overrides `default`; client commands only log warnings so
/// their own output stays readable.
fn init_tracing(default: &str) {
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new(default));
    let _ = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_target(true)
        .try_init();
}
