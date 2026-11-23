//! Process isolation for external plugins (`docs/design.md` section 11).
//!
//! Each plugin runs under `bubblewrap` with every namespace unshared: the
//! system is read-only, the plugin directory is read-only, `/tmp` is
//! private and there is no home, D-Bus, Wayland or network. The `network`
//! capability shares the network namespace. Around that, a transient
//! systemd scope caps memory and tasks; exceeding them kills the plugin,
//! which counts as a crash for backoff and the circuit breaker.

use std::{
    ffi::OsString,
    io,
    path::Path,
    process::{Child, Command, Stdio},
    sync::{
        Mutex, OnceLock,
        atomic::{AtomicU64, Ordering},
        mpsc::{self, Sender},
    },
    thread,
};

use askoala_protocol::manifest::capability;
use tracing::warn;

/// Sandboxing and resource policy shared by all plugins.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SandboxConfig {
    /// Run plugins without isolation when bubblewrap is unusable.
    pub allow_unsandboxed: bool,
    /// systemd `MemoryMax`, e.g. `512M`; empty disables the limit.
    pub memory_max: String,
    /// systemd `TasksMax`; 0 disables the limit.
    pub tasks_max: u32,
    /// Off in tests that run helper scripts from the build directory.
    pub enabled: bool,
}

impl Default for SandboxConfig {
    fn default() -> Self {
        Self {
            allow_unsandboxed: false,
            memory_max: "512M".to_owned(),
            tasks_max: 64,
            enabled: true,
        }
    }
}

/// Whether plugins will be isolated, for diagnostics.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum SandboxState {
    Isolated,
    /// bubblewrap is unusable and `allow_unsandboxed` lets plugins run.
    Unisolated(String),
    /// bubblewrap is unusable; plugins are refused.
    Unavailable(String),
    Disabled,
}

static SYSTEMD_RUN: OnceLock<bool> = OnceLock::new();

type SpawnRequest = (Command, Sender<io::Result<Child>>);

/// Starts `command` from one long-lived thread. `--die-with-parent` (Linux
/// `PR_SET_PDEATHSIG`) fires when the *thread* that forked the child exits,
/// so a plugin started from a short-lived query thread would be killed as
/// soon as that query finished.
///
/// # Errors
///
/// Returns the spawn error, or an error when the spawner thread is gone.
pub fn spawn(command: Command) -> io::Result<Child> {
    static SPAWNER: OnceLock<Option<Mutex<Sender<SpawnRequest>>>> = OnceLock::new();
    let spawner = SPAWNER.get_or_init(|| {
        let (sender, receiver) = mpsc::channel::<SpawnRequest>();
        thread::Builder::new()
            .name("askoala-plugin-spawner".to_owned())
            .spawn(move || {
                for (mut command, reply) in receiver {
                    let _ = reply.send(command.spawn());
                }
            })
            .ok()
            .map(|_| Mutex::new(sender))
    });
    let unavailable = || io::Error::other("plugin spawner thread is unavailable");
    let (reply, result) = mpsc::channel();
    spawner
        .as_ref()
        .ok_or_else(unavailable)?
        .lock()
        .map_err(|_| unavailable())?
        .send((command, reply))
        .map_err(|_| unavailable())?;
    result.recv().map_err(|_| unavailable())?
}
/// Scope names are unique per start: a restarted plugin's old scope may
/// still be stopping.
static STARTS: AtomicU64 = AtomicU64::new(0);

/// Configuration files a dynamically linked program or TLS client needs.
const ETC_FILES: &[&str] = &[
    "/etc/ld.so.cache",
    "/etc/ld.so.conf",
    "/etc/ld.so.conf.d",
    "/etc/localtime",
    "/etc/nsswitch.conf",
    "/etc/passwd",
    "/etc/group",
    "/etc/ssl",
    "/etc/pki",
    "/etc/crypto-policies",
    "/etc/alternatives",
];

/// Extra files for name resolution with the `network` capability.
const NETWORK_FILES: &[&str] = &[
    "/etc/resolv.conf",
    "/etc/hosts",
    "/etc/gai.conf",
    "/etc/host.conf",
    "/run/systemd/resolve",
];

/// Merged-/usr layout links, created only where the host has them.
const USR_LINKS: &[(&str, &str)] = &[
    ("/bin", "usr/bin"),
    ("/sbin", "usr/sbin"),
    ("/lib", "usr/lib"),
    ("/lib64", "usr/lib64"),
];

/// Probes bubblewrap once per process: missing binaries and disabled user
/// namespaces both show up here.
fn bwrap_problem() -> Option<&'static str> {
    static PROBLEM: OnceLock<Option<String>> = OnceLock::new();
    PROBLEM
        .get_or_init(|| {
            let mut command = Command::new("bwrap");
            command.args(base_args()).arg("--").arg("true");
            match command
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::piped())
                .output()
            {
                Ok(output) if output.status.success() => None,
                Ok(output) => Some(format!(
                    "bubblewrap failed: {}",
                    String::from_utf8_lossy(&output.stderr).trim()
                )),
                Err(error) => Some(format!("bubblewrap is not available: {error}")),
            }
        })
        .as_deref()
}

impl SandboxState {
    /// One-line summary for diagnostics.
    #[must_use]
    pub fn describe(&self) -> String {
        match self {
            Self::Isolated => "bubblewrap".to_owned(),
            Self::Unisolated(problem) => format!("not isolated (allowed): {problem}"),
            Self::Unavailable(problem) => format!("unavailable, plugins refused: {problem}"),
            Self::Disabled => "disabled".to_owned(),
        }
    }
}

#[must_use]
pub fn state(config: &SandboxConfig) -> SandboxState {
    if !config.enabled {
        return SandboxState::Disabled;
    }
    match bwrap_problem() {
        None => SandboxState::Isolated,
        Some(problem) if config.allow_unsandboxed => SandboxState::Unisolated(problem.to_owned()),
        Some(problem) => SandboxState::Unavailable(problem.to_owned()),
    }
}

fn base_args() -> Vec<OsString> {
    let mut args: Vec<OsString> = [
        "--unshare-all",
        "--die-with-parent",
        "--new-session",
        "--cap-drop",
        "ALL",
        "--clearenv",
        "--ro-bind",
        "/usr",
        "/usr",
        "--proc",
        "/proc",
        "--dev",
        "/dev",
        "--tmpfs",
        "/tmp",
    ]
    .into_iter()
    .map(OsString::from)
    .collect();
    for (link, target) in USR_LINKS {
        if Path::new(link).is_symlink() {
            args.extend(["--symlink", target, link].map(OsString::from));
        }
    }
    args
}

/// Builds the command that starts `executable` from `dir` for plugin `id`
/// with the given grants.
///
/// # Errors
///
/// Returns a message when isolation is required but unavailable.
pub fn command(
    config: &SandboxConfig,
    id: &str,
    dir: &Path,
    executable: &Path,
    granted: &[String],
) -> Result<Command, String> {
    let isolate = match state(config) {
        SandboxState::Isolated => true,
        SandboxState::Disabled => false,
        SandboxState::Unisolated(problem) => {
            warn!(plugin = id, problem, "running plugin without isolation");
            false
        }
        SandboxState::Unavailable(problem) => {
            return Err(format!(
                "{problem}. Plugins only run sandboxed; set [plugins] allow_unsandboxed = true \
                 in config.toml to run them without isolation"
            ));
        }
    };
    let mut argv: Vec<OsString> = Vec::new();
    if let Some(systemd_run) = limits(config, id) {
        argv.extend(systemd_run);
    }
    if isolate {
        // Symlinked installs resolve to their store directory.
        let dir = std::fs::canonicalize(dir).unwrap_or_else(|_| dir.to_owned());
        let executable =
            std::fs::canonicalize(executable).unwrap_or_else(|_| executable.to_owned());
        argv.push("bwrap".into());
        argv.extend(base_args());
        let network = granted
            .iter()
            .any(|capability| capability == capability::NETWORK);
        let mut files: Vec<&str> = ETC_FILES.to_vec();
        if network {
            argv.push("--share-net".into());
            files.extend(NETWORK_FILES);
        }
        for file in files {
            argv.extend(["--ro-bind-try", file, file].map(OsString::from));
        }
        argv.extend([
            OsString::from("--ro-bind"),
            dir.clone().into(),
            dir.clone().into(),
        ]);
        argv.extend([OsString::from("--chdir"), dir.into()]);
        for (key, value) in environment(id) {
            argv.extend([OsString::from("--setenv"), key.into(), value]);
        }
        argv.push("--".into());
        argv.push(executable.into());
    } else {
        argv.push(executable.into());
    }
    let mut command = Command::new(&argv[0]);
    command.args(&argv[1..]).current_dir(dir);
    if !isolate {
        command.env("ASKOALA_PLUGIN_ID", id);
    }
    Ok(command)
}

/// The whole environment inside the sandbox.
fn environment(id: &str) -> Vec<(&'static str, OsString)> {
    let mut environment = vec![
        ("PATH", OsString::from("/usr/bin")),
        ("HOME", OsString::from("/tmp")),
        ("TMPDIR", OsString::from("/tmp")),
        ("ASKOALA_PLUGIN_ID", OsString::from(id)),
    ];
    for key in ["LANG", "LC_ALL", "LC_MESSAGES", "TZ"] {
        if let Some(value) = std::env::var_os(key) {
            environment.push((key, value));
        }
    }
    environment
}

/// `systemd-run --user --scope` with the configured limits, if any and if
/// systemd is reachable.
fn limits(config: &SandboxConfig, id: &str) -> Option<Vec<OsString>> {
    if !config.enabled || (config.memory_max.is_empty() && config.tasks_max == 0) {
        return None;
    }
    let available = *SYSTEMD_RUN.get_or_init(|| {
        Command::new("systemd-run")
            .args(["--user", "--scope", "--quiet", "--collect", "--", "true"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|status| status.success())
    });
    if !available {
        warn!(
            plugin = id,
            "systemd-run unavailable; plugin runs without resource limits"
        );
        return None;
    }
    let mut argv: Vec<OsString> = [
        "systemd-run",
        "--user",
        "--scope",
        "--quiet",
        "--collect",
        "--slice=app-askoala-plugins.slice",
        "-p",
        "CPUWeight=50",
    ]
    .into_iter()
    .map(OsString::from)
    .collect();
    let start = STARTS.fetch_add(1, Ordering::Relaxed);
    argv.push(format!("--unit=askoala-plugin-{id}-{}-{start}", std::process::id()).into());
    if !config.memory_max.is_empty() {
        argv.extend([
            "-p".into(),
            format!("MemoryMax={}", config.memory_max).into(),
        ]);
        // Without this the plugin would swap instead of being stopped.
        argv.extend(["-p".into(), "MemorySwapMax=0".into()]);
    }
    if config.tasks_max > 0 {
        argv.extend(["-p".into(), format!("TasksMax={}", config.tasks_max).into()]);
    }
    argv.push("--".into());
    Some(argv)
}
