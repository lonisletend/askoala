use anyhow::{Result, bail};
use askoala_core::CommandRequest;
use clap::{Parser, Subcommand};

use crate::plugins::PluginCommand;

#[derive(Debug, Parser)]
#[allow(clippy::struct_excessive_bools, reason = "independent CLI flags")]
#[command(
    name = "askoala",
    version,
    about = "Askoala launcher and control client"
)]
pub(crate) struct Cli {
    #[arg(long, conflicts_with_all = ["show", "hide", "invoke"])]
    toggle: bool,

    #[arg(long, conflicts_with_all = ["toggle", "hide", "invoke"])]
    show: bool,

    #[arg(long, conflicts_with_all = ["toggle", "show", "invoke", "plugin", "query", "selection"])]
    hide: bool,

    #[arg(long, value_name = "PLUGIN", conflicts_with_all = ["toggle", "show", "hide"])]
    invoke: Option<String>,

    #[arg(long, value_name = "PLUGIN")]
    plugin: Option<String>,

    #[arg(long, value_name = "TEXT")]
    query: Option<String>,

    /// Read the active selection (falling back to the clipboard) as input.
    #[arg(long)]
    selection: bool,

    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Clone, Debug, Subcommand)]
enum Command {
    Daemon,
    /// Print diagnostics; `--export` writes a report for bug reports.
    Doctor {
        /// Write diagnostics, config and recent logs to this file.
        #[arg(long, value_name = "FILE")]
        export: Option<std::path::PathBuf>,
    },
    /// Install and manage plugins.
    Plugin {
        #[command(subcommand)]
        command: PluginCommand,
    },
    /// Check for updates and optionally install the latest release.
    Update {
        /// Check for updates without installing.
        #[arg(long)]
        check: bool,
    },
}

#[derive(Debug, Eq, PartialEq)]
pub(crate) enum Operation {
    Daemon,
    Doctor { export: Option<std::path::PathBuf> },
    Plugin(PluginCommand),
    Update { check: bool },
    Request(CommandRequest),
}

impl Cli {
    pub fn is_daemon(&self) -> bool {
        matches!(self.command, Some(Command::Daemon))
    }

    pub fn operation(self) -> Result<Operation> {
        if let Some(command) = self.command {
            if self.toggle
                || self.show
                || self.hide
                || self.invoke.is_some()
                || self.plugin.is_some()
                || self.query.is_some()
                || self.selection
            {
                bail!("subcommands cannot be combined with window arguments");
            }
            return Ok(match command {
                Command::Daemon => Operation::Daemon,
                Command::Doctor { export } => Operation::Doctor { export },
                Command::Plugin { command } => Operation::Plugin(command),
                Command::Update { check } => Operation::Update { check },
            });
        }

        if self.hide {
            return Ok(Operation::Request(CommandRequest::hide()));
        }
        if let Some(plugin) = self.invoke {
            validate_plugin(&plugin)?;
            return Ok(Operation::Request(
                CommandRequest::invoke(plugin, self.query).with_selection(self.selection),
            ));
        }
        if let Some(plugin) = &self.plugin {
            validate_plugin(plugin)?;
        }
        if self.toggle {
            return Ok(Operation::Request(
                CommandRequest::toggle(self.plugin, self.query).with_selection(self.selection),
            ));
        }

        Ok(Operation::Request(
            CommandRequest::show(self.plugin, self.query).with_selection(self.selection),
        ))
    }
}

fn validate_plugin(plugin: &str) -> Result<()> {
    if plugin.is_empty()
        || !plugin
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
    {
        bail!("plugin ID must contain only ASCII letters, numbers, '.', '-' or '_'");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use askoala_core::WindowAction;

    use super::*;

    #[test]
    fn no_arguments_defaults_to_show() {
        let operation = Cli::try_parse_from(["askoala"])
            .unwrap()
            .operation()
            .unwrap();
        assert_eq!(
            operation,
            Operation::Request(CommandRequest::show(None, None))
        );
    }

    #[test]
    fn parses_plugin_toggle_request() {
        let operation = Cli::try_parse_from([
            "askoala",
            "--toggle",
            "--plugin",
            "clip-stack",
            "--query",
            "hello",
        ])
        .unwrap()
        .operation()
        .unwrap();
        let Operation::Request(request) = operation else {
            panic!("expected a request");
        };
        assert_eq!(request.action, WindowAction::Toggle);
        assert_eq!(request.plugin.as_deref(), Some("clip-stack"));
        assert_eq!(request.query.as_deref(), Some("hello"));
        assert!(!request.use_selection);
    }

    #[test]
    fn parses_selection_flag() {
        let operation = Cli::try_parse_from([
            "askoala",
            "--toggle",
            "--plugin",
            "ai.translate",
            "--selection",
        ])
        .unwrap()
        .operation()
        .unwrap();
        let Operation::Request(request) = operation else {
            panic!("expected a request");
        };
        assert_eq!(request.action, WindowAction::Toggle);
        assert_eq!(request.plugin.as_deref(), Some("ai.translate"));
        assert!(request.use_selection);
    }

    #[test]
    fn rejects_invalid_plugin_id() {
        let error = Cli::try_parse_from(["askoala", "--invoke", "bad/id"])
            .unwrap()
            .operation()
            .unwrap_err();
        assert!(error.to_string().contains("plugin ID"));
    }

    #[test]
    fn rejects_window_arguments_with_subcommands() {
        let error = Cli::try_parse_from(["askoala", "--query", "hello", "doctor"])
            .unwrap()
            .operation()
            .unwrap_err();
        assert!(error.to_string().contains("cannot be combined"));
    }

    #[test]
    fn parses_update_subcommand() {
        assert_eq!(
            Cli::try_parse_from(["askoala", "update"])
                .unwrap()
                .operation()
                .unwrap(),
            Operation::Update { check: false }
        );
        assert_eq!(
            Cli::try_parse_from(["askoala", "update", "--check"])
                .unwrap()
                .operation()
                .unwrap(),
            Operation::Update { check: true }
        );
    }
}
