mod broker;
mod cli;
mod dbus;
mod doctor;

use std::{
    process::ExitCode,
    sync::mpsc::{Receiver, TryRecvError},
    time::Duration,
};

use anyhow::{Context as _, Result};
use askoala_core::{AppConfig, AppPaths, CommandRequest, Database, WindowAction};
use askoala_platform_linux::{CompositorWindowState, GnomePlatform, LinuxPlatform};
use askoala_ui::{APP_ID, LauncherView, open_launcher_window};
use clap::Parser;
use gpui::{App, Application, Timer, WindowHandle};
use tracing::{error, info, warn};
use tracing_subscriber::EnvFilter;

use broker::CommandResponse;
use cli::{Cli, Operation};

const EXIT_RUNTIME_ERROR: u8 = 10;
const EXIT_REQUEST_REJECTED: u8 = 11;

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

fn run_daemon() -> Result<ExitCode> {
    let paths = AppPaths::discover().context("failed to initialize XDG paths")?;
    let config = AppConfig::load_or_create(&paths).context("failed to load configuration")?;
    let database = Database::open(&paths).context("failed to initialize database")?;
    info!(
        schema_version = database.schema_version(),
        "application state initialized"
    );

    let receiver = dbus::start_server()?;
    let platform = LinuxPlatform::detect();
    let status = platform.status();
    info!(?status.backend, detail = %status.detail, "selected Linux window backend");

    match platform {
        LinuxPlatform::Gnome(platform) => {
            match register_gnome_window(&platform, config.window.hide_on_focus_loss) {
                Ok(()) => run_gnome_daemon(receiver, platform, None),
                Err(error) => {
                    warn!(error = ?error, "GNOME registration failed; using fallback backend");
                    run_fallback_daemon(
                        receiver,
                        error.to_string(),
                        config.window.hide_on_focus_loss,
                    )?;
                }
            }
        }
        LinuxPlatform::ProcessRestart { reason } => {
            run_fallback_daemon(receiver, reason, config.window.hide_on_focus_loss)?;
        }
    }

    info!("daemon stopped");
    Ok(ExitCode::SUCCESS)
}

fn run_gnome_daemon(
    receiver: Receiver<broker::CommandEnvelope>,
    platform: GnomePlatform,
    first_command: Option<broker::CommandEnvelope>,
) {
    Application::new().run(move |cx: &mut App| {
        let window = match open_launcher_window(cx, "GNOME Shell platform backend", false) {
            Ok(window) => window,
            Err(error) => {
                error!(error = ?error, "failed to create launcher window");
                reject_pending_commands(&receiver, &format!("failed to create window: {error:#}"));
                cx.quit();
                return;
            }
        };

        cx.spawn(async move |cx| {
            // Give Mutter time to create and initially minimize the registered surface.
            Timer::after(Duration::from_millis(150)).await;
            let mut pending = first_command;
            loop {
                let command = match pending.take() {
                    Some(command) => command,
                    None => match receiver.try_recv() {
                        Ok(command) => command,
                        Err(TryRecvError::Empty) => {
                            Timer::after(Duration::from_millis(16)).await;
                            continue;
                        }
                        Err(TryRecvError::Disconnected) => break,
                    },
                };

                let should_quit = cx
                    .update(|cx| handle_gnome_command(command, &window, &platform, cx))
                    .unwrap_or(true);
                if should_quit {
                    break;
                }
            }
        })
        .detach();
    });
}

fn run_fallback_daemon(
    receiver: Receiver<broker::CommandEnvelope>,
    reason: String,
    hide_on_focus_loss: bool,
) -> Result<()> {
    let first_command = receiver
        .recv()
        .context("application command queue closed before the first request")?;
    if first_command.request.action == WindowAction::Hide {
        first_command.respond(CommandResponse::accepted("exiting"));
        return Ok(());
    }

    if let LinuxPlatform::Gnome(platform) = LinuxPlatform::detect() {
        match register_gnome_window(&platform, hide_on_focus_loss) {
            Ok(()) => {
                info!("GNOME platform became ready before the first window request");
                run_gnome_daemon(receiver, platform, Some(first_command));
                return Ok(());
            }
            Err(error) => {
                warn!(error = ?error, "late GNOME registration failed; keeping fallback backend");
            }
        }
    }

    Application::new().run(move |cx: &mut App| {
        let window =
            match open_launcher_window(cx, format!("process restart fallback: {reason}"), true) {
                Ok(window) => window,
                Err(error) => {
                    first_command.respond(CommandResponse::rejected(format!(
                        "failed to create window: {error:#}"
                    )));
                    cx.quit();
                    return;
                }
            };

        if let Err(error) = apply_and_focus(&window, &first_command.request, cx) {
            first_command.respond(CommandResponse::rejected(error));
            cx.quit();
            return;
        }
        first_command.respond(CommandResponse::accepted("visible"));

        cx.spawn(async move |cx| {
            loop {
                let command = match receiver.try_recv() {
                    Ok(command) => command,
                    Err(TryRecvError::Empty) => {
                        Timer::after(Duration::from_millis(16)).await;
                        continue;
                    }
                    Err(TryRecvError::Disconnected) => break,
                };

                let should_quit = cx
                    .update(|cx| handle_fallback_command(command, &window, cx))
                    .unwrap_or(true);
                if should_quit {
                    break;
                }
            }
        })
        .detach();
    });
    Ok(())
}

fn register_gnome_window(platform: &GnomePlatform, hide_on_focus_loss: bool) -> Result<()> {
    let registered = platform
        .register_window(APP_ID, true, hide_on_focus_loss)
        .context("failed to register the GPUI window with the GNOME platform")?;
    if !registered {
        anyhow::bail!("GNOME platform rejected the GPUI window registration");
    }
    Ok(())
}

fn handle_gnome_command(
    command: broker::CommandEnvelope,
    window: &WindowHandle<LauncherView>,
    platform: &GnomePlatform,
    cx: &mut App,
) -> bool {
    if !platform.status().available {
        command.respond(CommandResponse::restart_required(
            "GNOME platform extension disconnected",
        ));
        cx.quit();
        return true;
    }

    if command.request.action != WindowAction::Hide
        && let Err(error) = apply_request(window, &command.request, cx)
    {
        command.respond(CommandResponse::rejected(error));
        return false;
    }

    let operation = match command.request.action {
        WindowAction::Show | WindowAction::Invoke => platform.show_window(APP_ID),
        WindowAction::Hide => platform.hide_window(APP_ID),
        WindowAction::Toggle => platform.toggle_window(APP_ID),
    };
    match operation {
        Ok(false) => {
            command.respond(CommandResponse::rejected(
                "GNOME platform could not find the Askoala window",
            ));
            false
        }
        Ok(true) => match platform.window_state(APP_ID) {
            Ok(state) => {
                if state == CompositorWindowState::Visible
                    && let Err(error) = focus_window(window, cx)
                {
                    command.respond(CommandResponse::rejected(error));
                    return false;
                }
                command.respond(CommandResponse::accepted(compositor_state_name(state)));
                false
            }
            Err(error) => restart_after_platform_error(command, error, cx),
        },
        Err(error) => restart_after_platform_error(command, error, cx),
    }
}

fn handle_fallback_command(
    command: broker::CommandEnvelope,
    window: &WindowHandle<LauncherView>,
    cx: &mut App,
) -> bool {
    match command.request.action {
        WindowAction::Hide | WindowAction::Toggle => {
            command.respond(CommandResponse::accepted("exiting"));
            cx.quit();
            true
        }
        WindowAction::Show | WindowAction::Invoke => {
            match apply_and_focus(window, &command.request, cx) {
                Ok(()) => command.respond(CommandResponse::accepted("visible")),
                Err(error) => command.respond(CommandResponse::rejected(error)),
            }
            false
        }
    }
}

fn restart_after_platform_error(
    command: broker::CommandEnvelope,
    error: impl std::fmt::Display,
    cx: &mut App,
) -> bool {
    command.respond(CommandResponse::restart_required(format!(
        "GNOME platform became unavailable: {error}"
    )));
    cx.quit();
    true
}

fn apply_and_focus(
    window: &WindowHandle<LauncherView>,
    request: &CommandRequest,
    cx: &mut App,
) -> Result<(), String> {
    apply_request(window, request, cx)?;
    focus_window(window, cx)
}

fn apply_request(
    window: &WindowHandle<LauncherView>,
    request: &CommandRequest,
    cx: &mut App,
) -> Result<(), String> {
    window
        .update(cx, |view, _window, cx| view.apply_request(request, cx))
        .map_err(|error| format!("failed to update launcher request: {error:#}"))
}

fn focus_window(window: &WindowHandle<LauncherView>, cx: &mut App) -> Result<(), String> {
    window
        .update(cx, |view, window, _cx| {
            view.focus(window);
            window.activate_window();
        })
        .map_err(|error| format!("failed to focus launcher window: {error:#}"))?;
    cx.activate(true);
    Ok(())
}

fn compositor_state_name(state: CompositorWindowState) -> &'static str {
    match state {
        CompositorWindowState::Missing => "missing",
        CompositorWindowState::Minimized => "minimized",
        CompositorWindowState::Visible => "visible",
    }
}

fn reject_pending_commands(receiver: &Receiver<broker::CommandEnvelope>, message: &str) {
    while let Ok(command) = receiver.try_recv() {
        command.respond(CommandResponse::rejected(message));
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

pub(crate) const REQUEST_TIMEOUT: Duration = Duration::from_secs(5);
