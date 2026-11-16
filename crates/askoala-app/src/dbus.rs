use std::{
    process::{Command, Stdio},
    sync::mpsc::{Receiver, sync_channel},
    thread,
    time::{Duration, Instant},
};

use anyhow::{Context as _, Result, anyhow, bail};
use askoala_core::{CommandRequest, WindowAction};
use tracing::info;
use zbus::{
    blocking::{Connection, Proxy, connection},
    fdo::{self, RequestNameFlags},
    interface,
};

use crate::broker::{CommandBroker, CommandEnvelope, CommandResponse};

pub(crate) const APP_BUS_NAME: &str = "io.askoala.App";
pub(crate) const APP_OBJECT_PATH: &str = "/io/askoala/App";
pub(crate) const APP_INTERFACE: &str = "io.askoala.App";
const APP_PROTOCOL_VERSION: u32 = 1;
const ACTIVATION_TIMEOUT: Duration = Duration::from_secs(5);
const RETRY_INTERVAL: Duration = Duration::from_millis(50);

struct AppInterface {
    broker: CommandBroker,
}

#[interface(name = "io.askoala.App")]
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
}

impl AppInterface {
    fn dispatch(&self, request: CommandRequest) -> fdo::Result<(bool, String, String)> {
        self.broker
            .dispatch(request)
            .map(|response| (response.accepted, response.state, response.message))
            .map_err(|error| fdo::Error::Failed(error.to_string()))
    }
}

pub(crate) fn start_server() -> Result<Receiver<CommandEnvelope>> {
    let (broker, receiver) = CommandBroker::new();
    let (ready_sender, ready_receiver) = sync_channel(1);
    thread::Builder::new()
        .name("askoala-dbus".to_owned())
        .spawn(move || {
            let connection = connection::Builder::session()
                .and_then(|builder| builder.serve_at(APP_OBJECT_PATH, AppInterface { broker }))
                .and_then(connection::Builder::build);
            match connection {
                Ok(connection) => {
                    if let Err(error) = connection
                        .request_name_with_flags(APP_BUS_NAME, RequestNameFlags::DoNotQueue.into())
                    {
                        let _ = ready_sender.send(Err(error.to_string()));
                        return;
                    }
                    let _ = ready_sender.send(Ok::<(), String>(()));
                    info!(bus_name = APP_BUS_NAME, "D-Bus service ready");
                    hold_connection(connection);
                }
                Err(error) => {
                    let _ = ready_sender.send(Err(error.to_string()));
                }
            }
        })
        .context("failed to start D-Bus service thread")?;

    match ready_receiver.recv_timeout(ACTIVATION_TIMEOUT) {
        Ok(Ok(())) => Ok(receiver),
        Ok(Err(error)) => bail!("failed to own {APP_BUS_NAME}: {error}"),
        Err(error) => Err(anyhow!("D-Bus service startup timed out: {error}")),
    }
}

pub(crate) fn send_request_with_activation(request: &CommandRequest) -> Result<CommandResponse> {
    let response = send_request_activating(request)?;
    if response.state != "restart-required" {
        return Ok(response);
    }

    wait_for_service_exit()?;
    let response = send_request_activating(request)?;
    if response.state == "restart-required" {
        bail!("application requested more than one backend restart");
    }
    Ok(response)
}

fn send_request_activating(request: &CommandRequest) -> Result<CommandResponse> {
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

fn wait_for_service_exit() -> Result<()> {
    let deadline = Instant::now() + ACTIVATION_TIMEOUT;
    loop {
        let result = ping_service();
        if result.as_ref().is_err_and(service_is_unavailable) {
            return Ok(());
        }
        if Instant::now() >= deadline {
            return match result {
                Ok(_) => bail!("timed out waiting for the old application instance to exit"),
                Err(error) => Err(error.context("failed while waiting for application exit")),
            };
        }
        thread::sleep(RETRY_INTERVAL);
    }
}

fn ping_service() -> Result<u32> {
    let connection = Connection::session().context("failed to connect to the session bus")?;
    let proxy = Proxy::new(&connection, APP_BUS_NAME, APP_OBJECT_PATH, APP_INTERFACE)
        .context("failed to create application D-Bus proxy")?;
    proxy
        .call("Ping", &())
        .context("application D-Bus ping failed")
}

fn send_request(request: &CommandRequest) -> Result<CommandResponse> {
    let connection = Connection::session().context("failed to connect to the session bus")?;
    let proxy = Proxy::new(&connection, APP_BUS_NAME, APP_OBJECT_PATH, APP_INTERFACE)
        .context("failed to create application D-Bus proxy")?;
    let (accepted, state, message): (bool, String, String) = match request.action {
        WindowAction::Show => proxy.call(
            "Show",
            &(
                request.plugin.as_deref().unwrap_or(""),
                request.query.as_deref().unwrap_or(""),
            ),
        ),
        WindowAction::Hide => proxy.call("Hide", &()),
        WindowAction::Toggle => proxy.call(
            "Toggle",
            &(
                request.plugin.as_deref().unwrap_or(""),
                request.query.as_deref().unwrap_or(""),
            ),
        ),
        WindowAction::Invoke => proxy.call(
            "Invoke",
            &(
                request.plugin.as_deref().unwrap_or(""),
                request.query.as_deref().unwrap_or(""),
            ),
        ),
    }
    .context("application D-Bus request failed")?;
    Ok(CommandResponse {
        accepted,
        state,
        message,
    })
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

fn hold_connection(_connection: Connection) {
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
