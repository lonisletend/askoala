use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread,
};

use thiserror::Error;
use tracing::warn;
use zbus::{
    MatchRule,
    blocking::{Connection, MessageIterator, Proxy},
    fdo::NameOwnerChanged,
    message::Type as MessageType,
};

pub const GNOME_PLATFORM_BUS_NAME: &str = "io.askoala.Platform.Gnome";
pub const GNOME_PLATFORM_OBJECT_PATH: &str = "/io/askoala/Platform/Gnome";
pub const GNOME_PLATFORM_INTERFACE: &str = "io.askoala.Platform.Gnome";
pub const GNOME_PROTOCOL_VERSION: u32 = 1;
pub const WINDOW_CONTROL_CAPABILITY: &str = "window-control-v1";
pub const FOCUS_POLICY_CAPABILITY: &str = "focus-policy-v1";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BackendKind {
    GnomeShell,
    ProcessRestart,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PlatformStatus {
    pub backend: BackendKind,
    pub protocol_version: Option<u32>,
    pub capabilities: Vec<String>,
    pub available: bool,
    pub detail: String,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CompositorWindowState {
    Missing,
    Minimized,
    Visible,
}

#[derive(Debug, Error)]
pub enum PlatformError {
    #[error("failed to connect to the session bus: {0}")]
    SessionBus(#[source] zbus::Error),
    #[error("GNOME platform D-Bus call failed: {0}")]
    Dbus(#[source] zbus::Error),
    #[error("GNOME platform protocol {actual} is incompatible with required version {required}")]
    Protocol { actual: u32, required: u32 },
    #[error("GNOME platform is missing required capabilities: {0}")]
    Capabilities(String),
    #[error("GNOME platform returned unknown window state '{0}'")]
    WindowState(String),
}

#[derive(Clone)]
pub struct GnomePlatform {
    connection: Connection,
    available: Arc<AtomicBool>,
    protocol_version: u32,
    capabilities: Vec<String>,
}

#[derive(Clone)]
pub enum LinuxPlatform {
    Gnome(GnomePlatform),
    ProcessRestart { reason: String },
}

impl LinuxPlatform {
    #[must_use]
    pub fn detect() -> Self {
        match GnomePlatform::connect() {
            Ok(platform) => Self::Gnome(platform),
            Err(error) => Self::ProcessRestart {
                reason: error.to_string(),
            },
        }
    }

    #[must_use]
    pub fn status(&self) -> PlatformStatus {
        match self {
            Self::Gnome(platform) => platform.status(),
            Self::ProcessRestart { reason } => PlatformStatus {
                backend: BackendKind::ProcessRestart,
                protocol_version: None,
                capabilities: Vec::new(),
                available: false,
                detail: reason.clone(),
            },
        }
    }
}

impl GnomePlatform {
    /// Connects to and validates the GNOME platform extension.
    ///
    /// # Errors
    ///
    /// Returns an error when the bus, protocol, or required capabilities are unavailable.
    pub fn connect() -> Result<Self, PlatformError> {
        let connection = Connection::session().map_err(PlatformError::SessionBus)?;
        let proxy = platform_proxy(&connection)?;
        let protocol_version: u32 = proxy.call("Ping", &()).map_err(PlatformError::Dbus)?;
        validate_protocol(protocol_version)?;
        let capabilities: Vec<String> = proxy
            .call("GetCapabilities", &())
            .map_err(PlatformError::Dbus)?;
        validate_capabilities(&capabilities)?;
        drop(proxy);

        let available = Arc::new(AtomicBool::new(true));
        start_owner_monitor(Arc::clone(&available));
        Ok(Self {
            connection,
            available,
            protocol_version,
            capabilities,
        })
    }

    #[must_use]
    pub fn status(&self) -> PlatformStatus {
        PlatformStatus {
            backend: BackendKind::GnomeShell,
            protocol_version: Some(self.protocol_version),
            capabilities: self.capabilities.clone(),
            available: self.available.load(Ordering::Acquire),
            detail: "GNOME Shell platform extension".to_owned(),
        }
    }

    /// Registers the application's window policy before the window is created.
    ///
    /// # Errors
    ///
    /// Returns an error when the extension cannot accept the registration.
    pub fn register_window(
        &self,
        app_id: &str,
        start_hidden: bool,
        hide_on_focus_loss: bool,
    ) -> Result<bool, PlatformError> {
        self.call(
            "RegisterWindow",
            &(app_id, start_hidden, hide_on_focus_loss),
        )
    }

    /// Shows and activates the registered window.
    ///
    /// # Errors
    ///
    /// Returns an error when the extension call fails.
    pub fn show_window(&self, app_id: &str) -> Result<bool, PlatformError> {
        self.call("ShowWindow", &(app_id,))
    }

    /// Hides the registered window without a Shell animation.
    ///
    /// # Errors
    ///
    /// Returns an error when the extension call fails.
    pub fn hide_window(&self, app_id: &str) -> Result<bool, PlatformError> {
        self.call("HideWindow", &(app_id,))
    }

    /// Toggles the registered window.
    ///
    /// # Errors
    ///
    /// Returns an error when the extension call fails.
    pub fn toggle_window(&self, app_id: &str) -> Result<bool, PlatformError> {
        self.call("ToggleWindow", &(app_id,))
    }

    /// Updates the focus-loss policy.
    ///
    /// # Errors
    ///
    /// Returns an error when the extension call fails.
    pub fn set_hide_on_focus_loss(&self, enabled: bool) -> Result<bool, PlatformError> {
        self.call("SetHideOnFocusLoss", &(enabled,))
    }

    /// Reads the compositor's current state for the Askoala window.
    ///
    /// # Errors
    ///
    /// Returns an error when the extension call fails or returns an unknown state.
    pub fn window_state(&self, app_id: &str) -> Result<CompositorWindowState, PlatformError> {
        let state: String = self.call("GetWindowState", &(app_id,))?;
        parse_window_state(&state)
    }

    fn call<B, R>(&self, method: &str, body: &B) -> Result<R, PlatformError>
    where
        B: serde::ser::Serialize + zbus::zvariant::DynamicType,
        R: for<'d> zbus::zvariant::DynamicDeserialize<'d>,
    {
        let result = platform_proxy(&self.connection)?.call(method, body);
        match result {
            Ok(value) => {
                self.available.store(true, Ordering::Release);
                Ok(value)
            }
            Err(error) => {
                self.available.store(false, Ordering::Release);
                Err(PlatformError::Dbus(error))
            }
        }
    }
}

fn platform_proxy(connection: &Connection) -> Result<Proxy<'_>, PlatformError> {
    Proxy::new(
        connection,
        GNOME_PLATFORM_BUS_NAME,
        GNOME_PLATFORM_OBJECT_PATH,
        GNOME_PLATFORM_INTERFACE,
    )
    .map_err(PlatformError::Dbus)
}

fn validate_capabilities(capabilities: &[String]) -> Result<(), PlatformError> {
    let missing: Vec<_> = [WINDOW_CONTROL_CAPABILITY, FOCUS_POLICY_CAPABILITY]
        .into_iter()
        .filter(|required| !capabilities.iter().any(|actual| actual == required))
        .collect();
    if missing.is_empty() {
        Ok(())
    } else {
        Err(PlatformError::Capabilities(missing.join(", ")))
    }
}

fn validate_protocol(actual: u32) -> Result<(), PlatformError> {
    if actual == GNOME_PROTOCOL_VERSION {
        Ok(())
    } else {
        Err(PlatformError::Protocol {
            actual,
            required: GNOME_PROTOCOL_VERSION,
        })
    }
}

fn parse_window_state(state: &str) -> Result<CompositorWindowState, PlatformError> {
    match state {
        "missing" => Ok(CompositorWindowState::Missing),
        "minimized" => Ok(CompositorWindowState::Minimized),
        "visible" => Ok(CompositorWindowState::Visible),
        unknown => Err(PlatformError::WindowState(unknown.to_owned())),
    }
}

fn start_owner_monitor(available: Arc<AtomicBool>) {
    let result = thread::Builder::new()
        .name("askoala-platform-owner".to_owned())
        .spawn(move || {
            if let Err(error) = monitor_owner(&available) {
                available.store(false, Ordering::Release);
                warn!(%error, "GNOME platform owner monitor stopped");
            }
        });
    if let Err(error) = result {
        warn!(%error, "failed to start GNOME platform owner monitor");
    }
}

fn monitor_owner(available: &AtomicBool) -> Result<(), zbus::Error> {
    let connection = Connection::session()?;
    let rule = MatchRule::builder()
        .msg_type(MessageType::Signal)
        .sender("org.freedesktop.DBus")?
        .interface("org.freedesktop.DBus")?
        .member("NameOwnerChanged")?
        .add_arg(GNOME_PLATFORM_BUS_NAME)?
        .build();
    let iterator = MessageIterator::for_match_rule(rule, &connection, Some(4))?;
    for message in iterator {
        let message = message?;
        if let Some(signal) = NameOwnerChanged::from_message(message) {
            let _arguments = signal.args()?;
            // A replacement owner must complete protocol and capability negotiation in a
            // fresh process before it can control the application window.
            available.store(false, Ordering::Release);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_required_capabilities() {
        assert!(
            validate_capabilities(&[
                WINDOW_CONTROL_CAPABILITY.to_owned(),
                FOCUS_POLICY_CAPABILITY.to_owned(),
            ])
            .is_ok()
        );
        assert!(validate_capabilities(&[WINDOW_CONTROL_CAPABILITY.to_owned()]).is_err());
    }

    #[test]
    fn rejects_incompatible_protocol_versions() {
        assert!(validate_protocol(GNOME_PROTOCOL_VERSION).is_ok());
        assert!(validate_protocol(GNOME_PROTOCOL_VERSION + 1).is_err());
    }

    #[test]
    fn parses_known_window_states() {
        assert_eq!(
            parse_window_state("minimized").unwrap(),
            CompositorWindowState::Minimized
        );
        assert!(parse_window_state("closing").is_err());
    }
}
