use std::{env, path::Path, process::Command};

use anyhow::{Context as _, Result};
use askoala_core::{AppConfig, AppPaths, Database, SCHEMA_VERSION};
use askoala_platform_linux::{
    CLIPBOARD_CAPABILITY, GNOME_SUPERVISOR, GnomeExtension, LAUNCHER_SUPERVISOR_CAPABILITY,
    PASTE_CAPABILITY, SUPERVISOR_ENV, WINDOW_STYLE_CAPABILITY,
};
use askoala_ui::APP_ID;
use zbus::{blocking::Connection, blocking::fdo::DBusProxy, names::BusName};

use crate::dbus::APP_BUS_NAME;

const EXTENSION_UUID: &str = "askoala@askoala.lonestack.com";
/// Journal lines included in an export.
const EXPORT_LOG_LINES: &str = "400";

/// Writes `askoala doctor` output, the config file and recent daemon and
/// extension logs to `path` (0600). Clipboard contents never appear: the
/// history database is not included and logs do not contain copied text.
///
/// # Errors
///
/// Fails when the file cannot be written.
pub(crate) fn export(path: &Path) -> Result<()> {
    use std::{fmt::Write as _, io::Write as _, os::unix::fs::OpenOptionsExt};

    let executable = env::current_exe().context("cannot locate the askoala executable")?;
    let diagnostics = command_output_raw(&executable.to_string_lossy(), &["doctor"]);
    let paths = AppPaths::discover().context("failed to initialize XDG paths")?;
    let config = std::fs::read_to_string(paths.config_file())
        .unwrap_or_else(|error| format!("(cannot read: {error})"));
    let daemon_log = command_output_raw(
        "journalctl",
        &[
            "--user",
            "-t",
            "askoala",
            "-n",
            EXPORT_LOG_LINES,
            "--no-pager",
            "-o",
            "short-iso",
        ],
    );
    let shell_log = command_output_raw(
        "journalctl",
        &[
            "--user",
            "_COMM=gnome-shell",
            "--grep",
            "(?i)askoala",
            "-n",
            "100",
            "--no-pager",
            "-o",
            "short-iso",
        ],
    );
    let mut report = String::new();
    let _ = writeln!(report, "# Askoala diagnostic report\n");
    let _ = writeln!(report, "askoala {}\n", env!("CARGO_PKG_VERSION"));
    for (title, body) in [
        ("askoala doctor", diagnostics),
        ("config.toml", config),
        ("daemon log (journalctl --user -t askoala)", daemon_log),
        ("GNOME Shell log lines mentioning Askoala", shell_log),
    ] {
        let _ = writeln!(report, "## {title}\n\n```\n{}\n```\n", body.trim_end());
    }
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(path)
        .with_context(|| format!("cannot write {}", path.display()))?;
    file.write_all(report.as_bytes())
        .with_context(|| format!("cannot write {}", path.display()))?;
    println!("Wrote {} ({} bytes)", path.display(), report.len());
    println!("Review it before sharing: it contains paths and app names from your session.");
    Ok(())
}

pub(crate) fn run() -> Result<()> {
    let paths = AppPaths::discover().context("failed to initialize XDG paths")?;
    let database = Database::open(&paths).context("failed to initialize database")?;
    let (config, config_error) = AppConfig::load_or_default(&paths);
    let extension = GnomeExtension::connect();
    let session_type = env::var("XDG_SESSION_TYPE").unwrap_or_else(|_| "unknown".to_owned());
    let shell_version = command_line("gnome-shell", &["--version"]);
    let extension_info = command_output("gnome-extensions", &["info", EXTENSION_UUID]);
    let package_version = field(&extension_info, "Version:").unwrap_or("unavailable");
    let extension_state = field(&extension_info, "State:").unwrap_or("unavailable");
    let pkg_config = command_line("pkg-config", &["--modversion", "xkbcommon-x11"]);
    let library_path = env::var("LIBRARY_PATH").unwrap_or_else(|_| "unset".to_owned());
    let (owner_pid, supervisor) = daemon_owner();

    // The extension is optional, so only a non-Wayland session is a warning.
    println!(
        "doctor.status={}",
        if session_type == "wayland" && config_error.is_none() {
            "ok"
        } else {
            "warning"
        }
    );
    print_config(&paths, config_error.as_ref());
    println!("session.type={session_type}");
    println!("session.wayland={}", session_type == "wayland");
    println!("shell.version={shell_version}");
    println!("window.lifecycle=remap");
    println!("extension.uuid={EXTENSION_UUID}");
    println!("extension.package_version={package_version}");
    println!("extension.state={extension_state}");
    match &extension {
        Ok(extension) => {
            println!(
                "extension.protocol_version={}",
                extension.protocol_version()
            );
            println!(
                "extension.capabilities={}",
                extension.capabilities().join(",")
            );
        }
        Err(error) => {
            println!("extension.protocol_version=unavailable");
            println!("extension.detail={}", one_line(&error.to_string()));
        }
    }
    let extension = extension.ok();
    let has = |capability: &str| {
        extension
            .as_ref()
            .is_some_and(|extension| extension.has_capability(capability))
    };
    println!("appearance.mode={}", config.appearance.mode.as_str());
    print_theme(&config, &paths);
    println!(
        "appearance.blur={}",
        match (
            config.appearance.mode.wants_blur(),
            has(WINDOW_STYLE_CAPABILITY)
        ) {
            (false, _) => "disabled",
            (true, true) => "active",
            (true, false) => "unavailable",
        }
    );
    println!("daemon.pid={owner_pid}");
    println!("daemon.supervisor={supervisor}");
    print_clipboard(&config, &paths, &has, &supervisor);
    let window_list = extension
        .as_ref()
        .filter(|_| has(LAUNCHER_SUPERVISOR_CAPABILITY))
        .map_or_else(
            || "unknown".to_owned(),
            |extension| {
                extension.launcher_state(APP_ID).map_or_else(
                    |_| "unavailable".to_owned(),
                    |state| state.window.as_str().to_owned(),
                )
            },
        );
    println!("window.list={window_list}");
    println!(
        "window.hide_on_focus_loss={}",
        config.window.hide_on_focus_loss
    );
    print_plugins(&paths, &config.plugins);
    print_path("config", &paths.config_dir);
    print_path("state", &paths.state_dir);
    print_path("cache", &paths.cache_dir);
    print_path("data", &paths.data_dir);
    print_path("runtime", &paths.runtime_dir);
    println!("database.path={}", paths.database_file().display());
    println!("database.schema={}", database.schema_version());
    println!("database.schema_expected={SCHEMA_VERSION}");
    println!("build.xkbcommon_x11={pkg_config}");
    println!("build.library_path={}", one_line(&library_path));
    Ok(())
}

fn print_clipboard(
    config: &AppConfig,
    paths: &AppPaths,
    has: &impl Fn(&str) -> bool,
    supervisor: &str,
) {
    // The extension sends copies only to the daemon it supervises.
    println!(
        "clipboard.history={}",
        match (
            config.clipboard.record,
            has(CLIPBOARD_CAPABILITY),
            supervisor == GNOME_SUPERVISOR
        ) {
            (false, _, _) => "disabled",
            (true, true, true) => "recording",
            (true, true, false) => "waiting-for-supervised-daemon",
            (true, false, _) => "unavailable",
        }
    );
    println!(
        "clipboard.paste={}",
        if has(PASTE_CAPABILITY) {
            "gnome-extension"
        } else {
            "copy-only"
        }
    );
    println!(
        "clipboard.database={}",
        paths.state_dir.join("clipboard.sqlite").display()
    );
}

fn print_theme(config: &AppConfig, paths: &AppPaths) {
    let prefers_dark = command_line(
        "gsettings",
        &["get", "org.gnome.desktop.interface", "color-scheme"],
    )
    .contains("prefer-dark");
    let (theme, theme_error) = askoala_ui::theme::resolve(
        &config.appearance.theme,
        prefers_dark,
        &paths.config_dir.join("themes"),
    );
    println!(
        "appearance.theme={} (using {}{})",
        config.appearance.theme,
        theme.name,
        theme_error.map_or_else(String::new, |error| format!("; {}", one_line(&error)))
    );
}

fn print_config(paths: &AppPaths, error: Option<&askoala_core::ConfigError>) {
    println!(
        "config.status={}",
        error.map_or_else(
            || "ok".to_owned(),
            |error| format!("invalid, using defaults: {}", one_line(&error.to_string()))
        )
    );
    println!("config.path={}", paths.config_file().display());
}

/// Reports the PID owning the application name and who supervises it, read
/// from the environment the GNOME extension sets on its daemon.
fn daemon_owner() -> (String, String) {
    let pid = Connection::session().ok().and_then(|connection| {
        let proxy = DBusProxy::new(&connection).ok()?;
        let name = BusName::try_from(APP_BUS_NAME).ok()?;
        proxy.get_connection_unix_process_id(name).ok()
    });
    let Some(pid) = pid else {
        return ("none".to_owned(), "none".to_owned());
    };
    let supervised = std::fs::read(format!("/proc/{pid}/environ")).is_ok_and(|environ| {
        let expected = format!("{SUPERVISOR_ENV}={GNOME_SUPERVISOR}");
        environ
            .split(|byte| *byte == 0)
            .any(|entry| entry == expected.as_bytes())
    });
    let supervisor = if supervised { GNOME_SUPERVISOR } else { "none" };
    (pid.to_string(), supervisor.to_owned())
}

fn print_plugins(paths: &AppPaths, plugins: &askoala_core::PluginsConfig) {
    let sandbox = crate::plugins::sandbox_config(plugins);
    println!(
        "plugins.sandbox={}",
        askoala_plugin_runtime::sandbox::state(&sandbox).describe()
    );
    println!(
        "plugins.secrets={}",
        crate::plugins::secret_store(paths, plugins).describe()
    );
    println!(
        "plugins.limits=MemoryMax={} TasksMax={}",
        if sandbox.memory_max.is_empty() {
            "none"
        } else {
            &sandbox.memory_max
        },
        sandbox.tasks_max
    );

    let discovery = askoala_plugin_runtime::discover(
        &askoala_plugin_runtime::search_roots(&paths.data_dir),
        &[
            askoala_launch::COMMAND_ID.to_owned(),
            askoala_plugin_manager::COMMAND_ID.to_owned(),
            askoala_ui::SHORTCUTS_COMMAND_ID.to_owned(),
            askoala_clip_stack::COMMAND_ID.to_owned(),
            askoala_quicklinks::COMMAND_ID.to_owned(),
            crate::themes::COMMAND_ID.to_owned(),
            crate::settings::COMMAND_ID.to_owned(),
        ],
    );
    println!("plugins.count={}", discovery.plugins.len());
    for plugin in &discovery.plugins {
        println!(
            "plugins.{}={} {} {}",
            plugin.manifest.id,
            plugin.manifest.version,
            plugin.source.label(),
            plugin.dir.display()
        );
    }
    for (dir, problem) in &discovery.problems {
        println!("plugins.problem={}: {}", dir.display(), one_line(problem));
    }
}

fn print_path(name: &str, path: &Path) {
    println!("xdg.{name}={}", path.display());
}

/// Combined stdout and stderr, or the reason the program could not run.
fn command_output_raw(program: &str, arguments: &[&str]) -> String {
    match Command::new(program).args(arguments).output() {
        Ok(output) => {
            let mut text = String::from_utf8_lossy(&output.stdout).into_owned();
            text.push_str(&String::from_utf8_lossy(&output.stderr));
            text
        }
        Err(error) => format!("(cannot run {program}: {error})"),
    }
}

fn command_line(program: &str, arguments: &[&str]) -> String {
    let output = command_output(program, arguments);
    if output.is_empty() {
        "unavailable".to_owned()
    } else {
        one_line(&output)
    }
}

fn command_output(program: &str, arguments: &[&str]) -> String {
    // Parsed fields such as `Version:` are translated in non-English locales.
    Command::new(program)
        .args(arguments)
        .env("LC_ALL", "C")
        .output()
        .ok()
        .filter(|output| output.status.success())
        .map(|output| String::from_utf8_lossy(&output.stdout).trim().to_owned())
        .unwrap_or_default()
}

fn field<'a>(contents: &'a str, prefix: &str) -> Option<&'a str> {
    contents
        .lines()
        .map(str::trim)
        .find_map(|line| line.strip_prefix(prefix).map(str::trim))
        .filter(|value| !value.is_empty())
}

fn one_line(value: &str) -> String {
    value.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_extension_info_fields() {
        let info = "  Version: 3\n  State: ACTIVE\n";
        assert_eq!(field(info, "Version:"), Some("3"));
        assert_eq!(field(info, "State:"), Some("ACTIVE"));
    }

    #[test]
    fn normalizes_diagnostic_values_to_one_line() {
        assert_eq!(one_line("one\n two\tthree"), "one two three");
    }
}
