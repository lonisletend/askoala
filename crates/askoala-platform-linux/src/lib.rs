//! Client for the optional GNOME Shell extension.
//!
//! Window lifecycle no longer depends on the extension: the daemon destroys
//! its window on hide and opens a new one on show. The extension adds what a
//! Wayland client cannot do on GNOME: keeping the window out of the Dock and
//! Alt+Tab (only for a daemon it spawned), centering it, and background blur.

pub mod hotkey;
pub mod keyring;

use std::{
    sync::{Arc, Mutex},
    thread,
};

use thiserror::Error;
use tracing::warn;
use zbus::{
    MatchRule,
    blocking::fdo::DBusProxy,
    blocking::{Connection, MessageIterator, Proxy},
    fdo::NameOwnerChanged,
    message::Type as MessageType,
    names::{BusName, OwnedUniqueName},
};

pub const GNOME_PLATFORM_BUS_NAME: &str = "com.lonestack.askoala.Platform.Gnome";
pub const GNOME_PLATFORM_OBJECT_PATH: &str = "/com/lonestack/askoala/Platform/Gnome";
pub const GNOME_PLATFORM_INTERFACE: &str = "com.lonestack.askoala.Platform.Gnome";
pub const GNOME_PROTOCOL_VERSION: u32 = 2;
/// `EnsureLauncher` and `GetLauncherState`: the extension spawns the daemon
/// and hides each of its windows from the window list once, at creation.
pub const LAUNCHER_SUPERVISOR_CAPABILITY: &str = "launcher-supervisor-v1";
/// `ConfigureWindows`: center new windows on the current monitor.
pub const WINDOW_STYLE_CAPABILITY: &str = "window-style-v1";
/// `SetWindowPosition`: set the vertical placement percentage for styled windows.
pub const WINDOW_POSITION_CAPABILITY: &str = "window-position-v1";
/// `LaunchApp`: activate or launch applications the way the Dash does.
pub const APP_LAUNCH_CAPABILITY: &str = "app-launch-v1";
/// `WatchClipboard` and the `ClipboardChanged` signal, sent only to the
/// daemon the extension supervises.
pub const CLIPBOARD_CAPABILITY: &str = "clipboard-v1";
/// `ClipboardImageChanged`, `CopyImage`, and `PasteImage`.
pub const CLIPBOARD_IMAGE_CAPABILITY: &str = "clipboard-image-v1";
/// `GetPasteTarget` and `Paste`: paste into the window active before Askoala.
pub const PASTE_CAPABILITY: &str = "paste-v1";
/// `OpenUri`: open a link with its default handler and focus.
pub const URI_OPEN_CAPABILITY: &str = "uri-open-v1";
/// `GetSelection`: read the active primary selection with clipboard fallback.
pub const SELECTION_CAPABILITY: &str = "selection-v1";
/// `FocusWindow`: raise and focus an existing Askoala window on Wayland.
pub const WINDOW_FOCUS_CAPABILITY: &str = "window-focus-v1";
/// Environment variable the extension sets on the daemon it supervises.
pub const SUPERVISOR_ENV: &str = "ASKOALA_SUPERVISOR";
pub const GNOME_SUPERVISOR: &str = "gnome-shell";

#[derive(Debug, Error)]
pub enum PlatformError {
    #[error("failed to connect to the session bus: {0}")]
    SessionBus(#[source] zbus::Error),
    #[error("GNOME extension D-Bus call failed: {0}")]
    Dbus(#[source] zbus::Error),
    #[error("GNOME extension protocol {actual} is incompatible with required version {required}")]
    Protocol { actual: u32, required: u32 },
}

/// Whether the current launcher window appears in the Dock and Alt+Tab.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum WindowListing {
    /// No launcher window exists.
    Missing,
    Listed,
    Hidden,
}

impl WindowListing {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Missing => "missing",
            Self::Listed => "listed",
            Self::Hidden => "hidden",
        }
    }

    fn parse(value: &str) -> Self {
        match value {
            "listed" => Self::Listed,
            "hidden" => Self::Hidden,
            _ => Self::Missing,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LauncherState {
    /// The extension runs a supervised daemon.
    pub running: bool,
    pub pid: Option<u32>,
    pub window: WindowListing,
}

/// A connected, protocol-compatible GNOME extension.
#[derive(Clone)]
pub struct GnomeExtension {
    connection: Connection,
    protocol_version: u32,
    capabilities: Vec<String>,
}

impl GnomeExtension {
    /// Connects to the extension and checks its protocol version.
    ///
    /// # Errors
    ///
    /// Returns an error when the session bus or extension is unavailable, or
    /// when its protocol version is incompatible.
    pub fn connect() -> Result<Self, PlatformError> {
        let connection = Connection::session().map_err(PlatformError::SessionBus)?;
        let proxy = proxy(&connection)?;
        let protocol_version: u32 = proxy.call("Ping", &()).map_err(PlatformError::Dbus)?;
        if protocol_version != GNOME_PROTOCOL_VERSION {
            return Err(PlatformError::Protocol {
                actual: protocol_version,
                required: GNOME_PROTOCOL_VERSION,
            });
        }
        let capabilities: Vec<String> = proxy
            .call("GetCapabilities", &())
            .map_err(PlatformError::Dbus)?;
        drop(proxy);
        Ok(Self {
            connection,
            protocol_version,
            capabilities,
        })
    }

    #[must_use]
    pub fn protocol_version(&self) -> u32 {
        self.protocol_version
    }

    #[must_use]
    pub fn capabilities(&self) -> &[String] {
        &self.capabilities
    }

    #[must_use]
    pub fn has_capability(&self, capability: &str) -> bool {
        self.capabilities.iter().any(|actual| actual == capability)
    }

    /// Asks the extension to start its supervised daemon if none is running.
    ///
    /// # Errors
    ///
    /// Returns an error when the extension call fails.
    pub fn ensure_launcher(&self) -> Result<bool, PlatformError> {
        self.call("EnsureLauncher", &())
    }

    /// Reports the supervised daemon and the current window's listing.
    ///
    /// # Errors
    ///
    /// Returns an error when the extension call fails.
    pub fn launcher_state(&self, app_id: &str) -> Result<LauncherState, PlatformError> {
        let (running, pid, window): (bool, String, String) =
            self.call("GetLauncherState", &(app_id,))?;
        Ok(LauncherState {
            running,
            pid: pid.parse().ok(),
            window: WindowListing::parse(&window),
        })
    }

    /// Sets which `app_id` windows the extension centers on the current
    /// monitor. The `blur` argument is kept for D-Bus protocol compatibility.
    ///
    /// # Errors
    ///
    /// Returns an error when the extension call fails.
    pub fn configure_windows(&self, app_id: &str, blur: bool) -> Result<bool, PlatformError> {
        self.call("ConfigureWindows", &(app_id, blur))
    }

    /// Sets the vertical placement percentage (`0` top, `50` center, `100`
    /// bottom) for styled windows, moving any open window immediately.
    ///
    /// # Errors
    ///
    /// Returns an error when the extension call fails.
    pub fn set_window_position(&self, percent: u32) -> Result<bool, PlatformError> {
        self.call("SetWindowPosition", &(percent,))
    }

    /// Raises and focuses an existing window identified by `app_id`.
    ///
    /// # Errors
    ///
    /// Returns an error when the extension call fails.
    pub fn focus_window(&self, app_id: &str) -> Result<bool, PlatformError> {
        self.call("FocusWindow", &(app_id,))
    }

    /// Focuses a running application or launches it; with `new_window`, asks
    /// it for another window. Returns the extension's result string.
    ///
    /// # Errors
    ///
    /// Returns an error when the extension call fails.
    pub fn launch_app(&self, desktop_id: &str, new_window: bool) -> Result<String, PlatformError> {
        self.call("LaunchApp", &(desktop_id, new_window))
    }

    /// Opens `uri` with its default application; `opened` on success.
    ///
    /// # Errors
    ///
    /// Returns an error when the extension call fails.
    pub fn open_uri(&self, uri: &str) -> Result<String, PlatformError> {
        self.call("OpenUri", &(uri,))
    }

    /// Name of the app [`Self::paste`] would paste into; empty when none.
    ///
    /// # Errors
    ///
    /// Returns an error when the extension call fails.
    pub fn paste_target(&self) -> Result<String, PlatformError> {
        self.call("GetPasteTarget", &())
    }

    /// Puts `text` on the clipboard and pastes it into the window that was
    /// active before Askoala. Returns `scheduled`, or `copied` when there is
    /// no target window.
    ///
    /// # Errors
    ///
    /// Returns an error when the extension call fails.
    pub fn paste(&self, text: &str) -> Result<String, PlatformError> {
        self.call("Paste", &(text,))
    }

    /// Puts image `data` with `mime` on the clipboard.
    ///
    /// # Errors
    ///
    /// Returns an error when the extension call fails.
    pub fn copy_image(&self, mime: &str, data: &[u8]) -> Result<bool, PlatformError> {
        self.call("CopyImage", &(mime, data))
    }

    /// Puts image `data` on the clipboard and pastes it into the previous
    /// window (`Ctrl+V`). Returns `scheduled`, or `copied` when there is no
    /// target window.
    ///
    /// # Errors
    ///
    /// Returns an error when the extension call fails.
    pub fn paste_image(&self, mime: &str, data: &[u8]) -> Result<String, PlatformError> {
        self.call("PasteImage", &(mime, data))
    }

    /// Reads the active primary selection, falling back to the clipboard.
    /// Returns `(text, source)` where `source` is `"selection"`, `"clipboard"`,
    /// or `""` when nothing is available.
    ///
    /// # Errors
    ///
    /// Returns an error when the extension call fails.
    pub fn selection(&self) -> Result<(String, String), PlatformError> {
        self.call("GetSelection", &())
    }

    fn call<B, R>(&self, method: &str, body: &B) -> Result<R, PlatformError>
    where
        B: serde::ser::Serialize + zbus::zvariant::DynamicType,
        R: for<'d> zbus::zvariant::DynamicDeserialize<'d>,
    {
        proxy(&self.connection)?
            .call(method, body)
            .map_err(PlatformError::Dbus)
    }
}

/// Calls `on_appeared` on a background thread each time the extension takes
/// its bus name, e.g. when it is enabled after the daemon started at login.
pub fn watch_extension(on_appeared: impl Fn() + Send + 'static) {
    let result = thread::Builder::new()
        .name("askoala-extension-watch".to_owned())
        .spawn(move || {
            if let Err(error) = watch(&on_appeared) {
                warn!(%error, "GNOME extension watcher stopped");
            }
        });
    if let Err(error) = result {
        warn!(%error, "failed to start GNOME extension watcher");
    }
}

fn watch(on_appeared: &impl Fn()) -> Result<(), zbus::Error> {
    let connection = Connection::session()?;
    let rule = MatchRule::builder()
        .msg_type(MessageType::Signal)
        .sender("org.freedesktop.DBus")?
        .interface("org.freedesktop.DBus")?
        .member("NameOwnerChanged")?
        .add_arg(GNOME_PLATFORM_BUS_NAME)?
        .build();
    for message in MessageIterator::for_match_rule(rule, &connection, Some(4))? {
        if let Some(signal) = NameOwnerChanged::from_message(message?)
            && signal.args()?.new_owner().is_some()
        {
            on_appeared();
        }
    }
    Ok(())
}

/// Calls `on_change` with a GNOME setting's value (as `gsettings get`
/// prints it, e.g. `true` or `'prefer-dark'`) now and whenever it changes.
/// Uses `gsettings monitor`, so no GIO bindings are needed; without
/// gsettings it reports an empty value once.
pub fn watch_setting(
    schema: &'static str,
    key: &'static str,
    on_change: impl Fn(&str) + Send + 'static,
) {
    let result = thread::Builder::new()
        .name(format!("askoala-watch-{key}"))
        .spawn(move || {
            let current = std::process::Command::new("gsettings")
                .args(["get", schema, key])
                .output()
                .map(|output| String::from_utf8_lossy(&output.stdout).trim().to_owned())
                .unwrap_or_default();
            on_change(&current);
            let child = std::process::Command::new("gsettings")
                .args(["monitor", schema, key])
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::null())
                .spawn();
            let Ok(mut child) = child else {
                return;
            };
            if let Some(stdout) = child.stdout.take() {
                use std::io::BufRead as _;
                // Lines look like "color-scheme: 'prefer-dark'".
                for line in std::io::BufReader::new(stdout)
                    .lines()
                    .map_while(Result::ok)
                {
                    let value = line
                        .split_once(": ")
                        .map_or(line.as_str(), |(_, value)| value);
                    on_change(value.trim());
                }
            }
            let _ = child.wait();
        });
    if let Err(error) = result {
        warn!(%error, key, "failed to start a settings watcher");
    }
}

/// GNOME's "High Contrast" accessibility setting.
pub fn watch_high_contrast(on_change: impl Fn(bool) + Send + 'static) {
    watch_setting(
        "org.gnome.desktop.a11y.interface",
        "high-contrast",
        move |value| {
            on_change(value == "true");
        },
    );
}

/// GNOME's Appearance → Style; `true` for dark.
pub fn watch_dark_style(on_change: impl Fn(bool) + Send + 'static) {
    watch_setting(
        "org.gnome.desktop.interface",
        "color-scheme",
        move |value| {
            on_change(value.contains("prefer-dark"));
        },
    );
}

/// Content of a clipboard copy reported by the extension.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ClipboardPayload {
    Text(String),
    Image { mime: String, data: Vec<u8> },
}

/// A copy reported by the extension. Secrets carry no payload data.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ClipboardEvent {
    pub payload: ClipboardPayload,
    /// Desktop id (or WM class) of the focused app when the copy happened.
    pub source_app: String,
    /// Marked by a password manager (`x-kde-passwordManagerHint`).
    pub secret: bool,
}

/// Receives `ClipboardChanged` on a dedicated connection. The extension
/// sends the signal only to the connection that called `WatchClipboard`, so
/// [`ClipboardWatch::register`] must run again whenever it reappears.
#[derive(Clone)]
pub struct ClipboardWatch {
    connection: Connection,
}

impl ClipboardWatch {
    /// Starts a thread that calls `on_change` for each copy.
    ///
    /// # Errors
    ///
    /// Returns an error when the session bus is unavailable.
    pub fn start(
        on_change: impl Fn(ClipboardEvent) + Send + 'static,
    ) -> Result<Self, PlatformError> {
        let connection = Connection::session().map_err(PlatformError::SessionBus)?;
        let reader = connection.clone();
        thread::Builder::new()
            .name("askoala-clipboard-watch".to_owned())
            .spawn(move || {
                if let Err(error) = read_clipboard(&reader, &on_change) {
                    warn!(%error, "clipboard watcher stopped");
                }
            })
            .map_err(|error| {
                PlatformError::SessionBus(zbus::Error::InputOutput(Arc::new(error)))
            })?;
        Ok(Self { connection })
    }

    /// Subscribes to copies. Returns false when the extension refused,
    /// e.g. because it did not start this daemon.
    ///
    /// # Errors
    ///
    /// Returns an error when the extension call fails.
    pub fn register(&self) -> Result<bool, PlatformError> {
        proxy(&self.connection)?
            .call("WatchClipboard", &())
            .map_err(PlatformError::Dbus)
    }
}

fn read_clipboard(
    connection: &Connection,
    on_change: &impl Fn(ClipboardEvent),
) -> Result<(), zbus::Error> {
    let rule = MatchRule::builder()
        .msg_type(MessageType::Signal)
        .interface(GNOME_PLATFORM_INTERFACE)?
        .path(GNOME_PLATFORM_OBJECT_PATH)?
        .build();
    let bus = DBusProxy::new(connection)?;
    // Only the current owner of the extension's name may report copies.
    let owner: Mutex<Option<OwnedUniqueName>> = Mutex::default();
    let is_extension = |sender: &str| {
        let mut owner = owner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if owner.as_deref().is_some_and(|name| name.as_str() == sender) {
            return true;
        }
        *owner = BusName::try_from(GNOME_PLATFORM_BUS_NAME)
            .ok()
            .and_then(|name| bus.get_name_owner(name).ok());
        owner.as_deref().is_some_and(|name| name.as_str() == sender)
    };
    for message in MessageIterator::for_match_rule(rule, connection, Some(64))? {
        let message = message?;
        let header = message.header();
        let Some(sender) = header.sender() else {
            continue;
        };
        if !is_extension(sender.as_str()) {
            warn!(%sender, "ignoring clipboard signal from another client");
            continue;
        }
        match header.member().map(zbus::names::MemberName::as_str) {
            Some("ClipboardChanged") => {
                match message.body().deserialize::<(String, String, bool)>() {
                    Ok((text, source_app, secret)) => on_change(ClipboardEvent {
                        payload: ClipboardPayload::Text(text),
                        source_app,
                        secret,
                    }),
                    Err(error) => warn!(%error, "malformed ClipboardChanged"),
                }
            }
            Some("ClipboardImageChanged") => {
                match message
                    .body()
                    .deserialize::<(String, Vec<u8>, String, bool)>()
                {
                    Ok((mime, data, source_app, secret)) => on_change(ClipboardEvent {
                        payload: ClipboardPayload::Image { mime, data },
                        source_app,
                        secret,
                    }),
                    Err(error) => warn!(%error, "malformed ClipboardImageChanged"),
                }
            }
            _ => {}
        }
    }
    Ok(())
}

fn proxy(connection: &Connection) -> Result<Proxy<'_>, PlatformError> {
    Proxy::new(
        connection,
        GNOME_PLATFORM_BUS_NAME,
        GNOME_PLATFORM_OBJECT_PATH,
        GNOME_PLATFORM_INTERFACE,
    )
    .map_err(PlatformError::Dbus)
}

#[cfg(test)]
mod tests {
    use super::WindowListing;

    #[test]
    fn parses_window_listing_and_treats_unknown_as_missing() {
        assert_eq!(WindowListing::parse("hidden"), WindowListing::Hidden);
        assert_eq!(WindowListing::parse("listed"), WindowListing::Listed);
        assert_eq!(WindowListing::parse("missing"), WindowListing::Missing);
        assert_eq!(WindowListing::parse("minimized"), WindowListing::Missing);
        assert_eq!(WindowListing::Hidden.as_str(), "hidden");
    }
}
