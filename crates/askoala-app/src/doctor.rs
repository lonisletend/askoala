use std::{env, path::Path, process::Command};

use anyhow::{Context as _, Result};
use askoala_core::{AppPaths, Database, SCHEMA_VERSION};
use askoala_platform_linux::{BackendKind, LinuxPlatform};

const EXTENSION_UUID: &str = "askoala@askoala.io";

pub(crate) fn run() -> Result<()> {
    let paths = AppPaths::discover().context("failed to initialize XDG paths")?;
    let database = Database::open(&paths).context("failed to initialize database")?;
    let platform = LinuxPlatform::detect();
    let status = platform.status();
    let session_type = env::var("XDG_SESSION_TYPE").unwrap_or_else(|_| "unknown".to_owned());
    let shell_version = command_line("gnome-shell", &["--version"]);
    let extension_info = command_output("gnome-extensions", &["info", EXTENSION_UUID]);
    let package_version = field(&extension_info, "Version:").unwrap_or("unavailable");
    let extension_state = field(&extension_info, "State:").unwrap_or("unavailable");
    let pkg_config = command_line("pkg-config", &["--modversion", "xkbcommon-x11"]);
    let library_path = env::var("LIBRARY_PATH").unwrap_or_else(|_| "unset".to_owned());

    println!(
        "doctor.status={}",
        if session_type == "wayland" && status.available {
            "ok"
        } else {
            "warning"
        }
    );
    println!("session.type={session_type}");
    println!("session.wayland={}", session_type == "wayland");
    println!("shell.version={shell_version}");
    println!("extension.uuid={EXTENSION_UUID}");
    println!("extension.package_version={package_version}");
    println!("extension.state={extension_state}");
    println!(
        "platform.protocol_version={}",
        status
            .protocol_version
            .map_or_else(|| "unavailable".to_owned(), |version| version.to_string())
    );
    println!(
        "platform.capabilities={}",
        if status.capabilities.is_empty() {
            "none".to_owned()
        } else {
            status.capabilities.join(",")
        }
    );
    println!("platform.available={}", status.available);
    println!("platform.detail={}", one_line(&status.detail));
    println!(
        "window.backend={}",
        match status.backend {
            BackendKind::GnomeShell => "gnome-shell",
            BackendKind::ProcessRestart => "process-restart",
        }
    );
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

fn print_path(name: &str, path: &Path) {
    println!("xdg.{name}={}", path.display());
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
    Command::new(program)
        .args(arguments)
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
