use std::{
    process::{Command, Stdio},
    sync::mpsc::sync_channel,
    thread,
    time::{Duration, Instant},
};

use anyhow::{Context as _, Result, anyhow, bail};
use askoala_core::{CommandRequest, WindowAction};
use tracing::{info, warn};
use zbus::{
    blocking::{Connection, Proxy, connection, fdo::DBusProxy},
    fdo::{self, RequestNameFlags},
    interface,
    names::{BusName, OwnedUniqueName},
};

use crate::broker::{CommandBroker, CommandResponse, DaemonEvent};

pub(crate) const APP_BUS_NAME: &str = "com.lonestack.askoala.App";
pub(crate) const APP_OBJECT_PATH: &str = "/com/lonestack/askoala/App";
pub(crate) const APP_INTERFACE: &str = "com.lonestack.askoala.App";
const APP_PROTOCOL_VERSION: u32 = 1;
const ACTIVATION_TIMEOUT: Duration = Duration::from_secs(5);
const RETRY_INTERVAL: Duration = Duration::from_millis(50);

struct AppInterface {
    broker: CommandBroker,
}

#[interface(name = "com.lonestack.askoala.App")]
impl AppInterface {
    #[allow(clippy::unused_self)]
    fn ping(&self) -> u32 {
        APP_PROTOCOL_VERSION
    }

    fn show(&self, plugin: &str, query: &str) -> fdo::Result<(bool, String, String)> {
        self.dispatch(CommandRequest::show(optional(plugin), optional(query)))
    }

    fn hide(&self) -> fdo::Result<(bool, String, String)> {
        self.dispatch(CommandRequest::hide())
    }

    fn toggle(&self, plugin: &str, query: &str) -> fdo::Result<(bool, String, String)> {
        self.dispatch(CommandRequest::toggle(optional(plugin), optional(query)))
    }

    fn invoke(&self, plugin: &str, query: &str) -> fdo::Result<(bool, String, String)> {
        self.dispatch(CommandRequest::invoke(plugin.to_owned(), optional(query)))
    }

    fn open_with_selection(
        &self,
        action: &str,
        plugin: &str,
        query: &str,
    ) -> fdo::Result<(bool, String, String)> {
        let request = match action {
            "toggle" => CommandRequest::toggle(optional(plugin), optional(query)),
            "invoke" => CommandRequest::invoke(plugin.to_owned(), optional(query)),
            _ => CommandRequest::show(optional(plugin), optional(query)),
        }
        .with_selection(true);
        self.dispatch(request)
    }

    /// Rediscovers plugins after the CLI changed them.
    fn reload_plugins(&self) {
        self.broker.notify(DaemonEvent::PluginsChanged);
    }
}

impl AppInterface {
    fn dispatch(&self, request: CommandRequest) -> fdo::Result<(bool, String, String)> {
        self.broker
            .dispatch(request)
            .map(|response| (response.accepted, response.state, response.message))
            .map_err(|error| fdo::Error::Failed(error.to_string()))
    }
}

/// Owns the application name and serves requests on a background thread.
///
/// A daemon supervised by the GNOME extension replaces any other owner; every
/// other daemon allows that replacement and exits when it loses the name, so
/// the supervised instance, whose window stays out of the window list, wins.
pub(crate) fn start_server(supervised: bool, broker: CommandBroker) -> Result<()> {
    let (ready_sender, ready_receiver) = sync_channel(1);
    thread::Builder::new()
        .name("askoala-dbus".to_owned())
        .spawn(move || {
            let connection = connection::Builder::session()
                .and_then(|builder| builder.serve_at(APP_OBJECT_PATH, AppInterface { broker }))
                .and_then(connection::Builder::build);
            match connection {
                Ok(connection) => {
                    let flags = if supervised {
                        RequestNameFlags::DoNotQueue | RequestNameFlags::ReplaceExisting
                    } else {
                        RequestNameFlags::DoNotQueue | RequestNameFlags::AllowReplacement
                    };
                    if let Err(error) = connection.request_name_with_flags(APP_BUS_NAME, flags) {
                        let _ = ready_sender.send(Err(error.to_string()));
                        return;
                    }
                    let _ = ready_sender.send(Ok::<(), String>(()));
                    info!(bus_name = APP_BUS_NAME, "D-Bus service ready");
                    hold_connection(&connection);
                }
                Err(error) => {
                    let _ = ready_sender.send(Err(error.to_string()));
                }
            }
        })
        .context("failed to start D-Bus service thread")?;

    match ready_receiver.recv_timeout(ACTIVATION_TIMEOUT) {
        Ok(Ok(())) => Ok(()),
        Ok(Err(error)) => bail!("failed to own {APP_BUS_NAME}: {error}"),
        Err(error) => Err(anyhow!("D-Bus service startup timed out: {error}")),
    }
}

pub(crate) fn send_request_with_activation(request: &CommandRequest) -> Result<CommandResponse> {
    let (response, replier) = send_request_activating(request)?;
    if response.state != "restart-required" {
        return Ok(response);
    }

    wait_for_owner_exit(replier.as_ref())?;
    let (response, _) = send_request_activating(request)?;
    if response.state == "restart-required" {
        bail!("application requested more than one backend restart");
    }
    Ok(response)
}

fn send_request_activating(
    request: &CommandRequest,
) -> Result<(CommandResponse, Option<OwnedUniqueName>)> {
    match send_request(request) {
        Ok(response) => Ok(response),
        Err(error) if service_is_unavailable(&error) => {
            spawn_daemon()?;
            let deadline = Instant::now() + ACTIVATION_TIMEOUT;
            loop {
                match send_request(request) {
                    Ok(response) => return Ok(response),
                    Err(retry_error)
                        if service_is_unavailable(&retry_error) && Instant::now() < deadline =>
                    {
                        thread::sleep(RETRY_INTERVAL);
                    }
                    Err(retry_error) => return Err(retry_error),
                }
            }
        }
        Err(error) => Err(error),
    }
}

/// Waits until `replier`, the instance that asked for a restart, releases the
/// application name. Pinging the name instead would auto-activate a new
/// daemon through the D-Bus service file and never observe the exit.
fn wait_for_owner_exit(replier: Option<&OwnedUniqueName>) -> Result<()> {
    let Some(replier) = replier else {
        bail!("restart reply did not identify the old application instance");
    };
    let connection = Connection::session().context("failed to connect to the session bus")?;
    let bus = DBusProxy::new(&connection).context("failed to create D-Bus daemon proxy")?;
    let name = BusName::try_from(APP_BUS_NAME).context("invalid application bus name")?;
    let deadline = Instant::now() + ACTIVATION_TIMEOUT;
    loop {
        match bus.get_name_owner(name.clone()) {
            Ok(owner) if owner != *replier => return Ok(()),
            Ok(_) => {}
            Err(fdo::Error::NameHasNoOwner(_)) => return Ok(()),
            Err(error) => {
                return Err(anyhow!(error).context("failed while waiting for application exit"));
            }
        }
        if Instant::now() >= deadline {
            bail!("timed out waiting for the old application instance to exit");
        }
        thread::sleep(RETRY_INTERVAL);
    }
}

/// Sends `request` and returns the response with the unique name of the
/// connection that answered it.
fn send_request(request: &CommandRequest) -> Result<(CommandResponse, Option<OwnedUniqueName>)> {
    let connection = Connection::session().context("failed to connect to the session bus")?;
    let proxy = Proxy::new(&connection, APP_BUS_NAME, APP_OBJECT_PATH, APP_INTERFACE)
        .context("failed to create application D-Bus proxy")?;
    let reply = if request.use_selection && request.action != WindowAction::Hide {
        let action = match request.action {
            WindowAction::Toggle => "toggle",
            WindowAction::Invoke => "invoke",
            WindowAction::Show | WindowAction::Hide => "show",
        };
        proxy.call_method(
            "OpenWithSelection",
            &(
                action,
                request.plugin.as_deref().unwrap_or(""),
                request.query.as_deref().unwrap_or(""),
            ),
        )
    } else {
        match request.action {
            WindowAction::Show => proxy.call_method(
                "Show",
                &(
                    request.plugin.as_deref().unwrap_or(""),
                    request.query.as_deref().unwrap_or(""),
                ),
            ),
            WindowAction::Hide => proxy.call_method("Hide", &()),
            WindowAction::Toggle => proxy.call_method(
                "Toggle",
                &(
                    request.plugin.as_deref().unwrap_or(""),
                    request.query.as_deref().unwrap_or(""),
                ),
            ),
            WindowAction::Invoke => proxy.call_method(
                "Invoke",
                &(
                    request.plugin.as_deref().unwrap_or(""),
                    request.query.as_deref().unwrap_or(""),
                ),
            ),
        }
    }
    .context("application D-Bus request failed")?;
    let replier = reply.header().sender().map(|name| name.to_owned().into());
    let (accepted, state, message): (bool, String, String) = reply
        .body()
        .deserialize()
        .context("invalid application D-Bus reply")?;
    Ok((
        CommandResponse {
            accepted,
            state,
            message,
        },
        replier,
    ))
}

/// Asks a running daemon to reload plugins; never starts one. Returns
/// whether a daemon was told.
pub(crate) fn reload_plugins() -> Result<bool> {
    let connection = Connection::session().context("failed to connect to the session bus")?;
    let bus = DBusProxy::new(&connection).context("failed to create D-Bus proxy")?;
    let name = BusName::try_from(APP_BUS_NAME).context("invalid bus name")?;
    if !bus
        .name_has_owner(name)
        .context("failed to look up the daemon")?
    {
        return Ok(false);
    }
    let proxy = Proxy::new(&connection, APP_BUS_NAME, APP_OBJECT_PATH, APP_INTERFACE)
        .context("failed to create application D-Bus proxy")?;
    proxy
        .call_method("ReloadPlugins", &())
        .context("daemon did not reload plugins")?;
    Ok(true)
}

fn spawn_daemon() -> Result<()> {
    let executable = std::env::current_exe().context("failed to locate askoala executable")?;
    Command::new(executable)
        .arg("daemon")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .context("failed to start askoala daemon")?;
    Ok(())
}

fn service_is_unavailable(error: &anyhow::Error) -> bool {
    let message = format!("{error:#}");
    message.contains("ServiceUnknown") || message.contains("NameHasNoOwner")
}

fn optional(value: &str) -> Option<String> {
    (!value.is_empty()).then(|| value.to_owned())
}

/// Keeps the connection alive and exits the process if another daemon takes
/// over the application name.
fn hold_connection(connection: &Connection) {
    let name_lost = DBusProxy::new(connection).and_then(|proxy| proxy.receive_name_lost());
    match name_lost {
        Ok(signals) => {
            for signal in signals {
                if signal
                    .args()
                    .is_ok_and(|args| args.name().as_str() == APP_BUS_NAME)
                {
                    info!(
                        bus_name = APP_BUS_NAME,
                        "application name taken over by another daemon; exiting"
                    );
                    std::process::exit(0);
                }
            }
        }
        Err(error) => warn!(%error, "failed to watch for application name loss"),
    }
    loop {
        thread::park();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_empty_dbus_strings_to_none() {
        assert_eq!(optional(""), None);
        assert_eq!(optional("launch"), Some("launch".to_owned()));
    }
}
