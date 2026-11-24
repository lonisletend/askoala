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
    run_gio("launch", desktop_file.as_os_str())
}

/// Opens a URI with its default handler through `gio open`, in a systemd
/// scope like [`launch`]. Callers must check the scheme first.
///
/// # Errors
///
/// Returns a message when neither `systemd-run` nor `gio` could be started.
pub fn open_uri(uri: &str) -> Result<(), String> {
    run_gio("open", OsStr::new(uri))
}

fn run_gio(verb: &str, target: &OsStr) -> Result<(), String> {
    let gio: [&OsStr; 3] = ["gio".as_ref(), verb.as_ref(), target];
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
                info!(verb, target = %target.to_string_lossy(), runner = ?argv[0], "started gio");
                return Ok(());
            }
            Err(error) => warn!(runner = ?argv[0], %error, "cannot start gio"),
        }
    }
    Err(format!(
        "cannot run gio {verb} {}",
        target.to_string_lossy()
    ))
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
