//! Starts applications without a shell (`docs/design.md` section 8.1).

use std::{
    ffi::OsStr,
    path::Path,
    process::{Command, Stdio},
};

use tracing::{info, warn};

/// Starts or focuses applications through the desktop shell, which, unlike
/// a client, can raise a running instance (GNOME: the extension's
/// `LaunchApp`, the same policy as the Dash).
pub trait AppActivator: Send + Sync {
    /// Returns `Ok(false)` when the shell cannot handle this application, so
    /// the caller falls back to [`launch`].
    ///
    /// # Errors
    ///
    /// Returns a message when the shell was reachable but the call failed.
    fn activate(&self, desktop_id: &str, new_window: bool) -> Result<bool, String>;
}

/// Launches a desktop file through `gio launch`, which handles field codes,
/// `DBusActivatable` and startup notification. Wrapped in a transient
/// systemd scope so the application leaves the daemon's cgroup and survives
/// daemon restarts.
///
/// # Errors
///
/// Returns a message when neither `systemd-run` nor `gio` could be started.
pub fn launch(desktop_file: &Path) -> Result<(), String> {
    let gio: [&OsStr; 3] = ["gio".as_ref(), "launch".as_ref(), desktop_file.as_os_str()];
    let scope: Vec<&OsStr> = [
        "systemd-run",
        "--user",
        "--scope",
        "--collect",
        "--quiet",
        "--",
    ]
    .into_iter()
    .map(OsStr::new)
    .chain(gio)
    .collect();
    for argv in [scope.as_slice(), &gio] {
        match spawn(argv) {
            Ok(()) => {
                info!(file = %desktop_file.display(), runner = ?argv[0], "launched application");
                return Ok(());
            }
            Err(error) => warn!(runner = ?argv[0], %error, "cannot start launcher"),
        }
    }
    Err(format!("cannot launch {}", desktop_file.display()))
}

/// Spawns and reaps in the background; never waits for the application.
fn spawn(argv: &[&OsStr]) -> std::io::Result<()> {
    let mut child = Command::new(argv[0])
        .args(&argv[1..])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(())
}
