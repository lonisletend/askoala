//! Maps typed input to a command (`docs/design.md` section 7).

use crate::provider::CommandInfo;

/// Commands known to the host. The root command receives input that does not
/// start with another command's alias.
#[derive(Clone, Debug)]
pub struct Registry {
    root: String,
    commands: Vec<CommandInfo>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Route<'a> {
    pub command: &'a str,
    pub args: &'a str,
}

impl Registry {
    /// # Panics
    ///
    /// Panics when `root` is not one of `commands`.
    #[must_use]
    pub fn new(root: impl Into<String>, commands: Vec<CommandInfo>) -> Self {
        let root = root.into();
        assert!(
            commands.iter().any(|command| command.id == root),
            "root command {root} is not registered"
        );
        Self { root, commands }
    }

    #[must_use]
    pub fn root(&self) -> &str {
        &self.root
    }

    #[must_use]
    pub fn commands(&self) -> &[CommandInfo] {
        &self.commands
    }

    #[must_use]
    pub fn get(&self, id: &str) -> Option<&CommandInfo> {
        self.commands.iter().find(|command| command.id == id)
    }

    /// Only the first whitespace-separated token is parsed, and only when
    /// whitespace follows it, so typing `clip` still searches for "clip"
    /// while `clip foo` opens the command with argument `foo`.
    #[must_use]
    pub fn route<'a>(&'a self, input: &'a str) -> Route<'a> {
        if let Some((token, rest)) = input.split_once(char::is_whitespace)
            && let Some(command) = self
                .commands
                .iter()
                .find(|command| command.id != self.root && command.matches(token))
        {
            return Route {
                command: &command.id,
                args: rest.trim_start(),
            };
        }
        Route {
            command: &self.root,
            args: input,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Registry, Route};
    use crate::provider::CommandInfo;

    fn registry() -> Registry {
        let command = |id: &str, aliases: &[&str]| CommandInfo {
            id: id.to_owned(),
            name: id.to_owned(),
            aliases: aliases.iter().map(|alias| (*alias).to_owned()).collect(),
            ..CommandInfo::default()
        };
        Registry::new(
            "launch",
            vec![
                command("launch", &[]),
                command("clip-stack", &["clip", "clipboard"]),
            ],
        )
    }

    #[test]
    fn alias_followed_by_space_selects_command() {
        let registry = registry();
        assert_eq!(
            registry.route("clip  foo bar"),
            Route {
                command: "clip-stack",
                args: "foo bar"
            }
        );
        assert_eq!(registry.route("clip-stack ").command, "clip-stack");
    }

    #[test]
    fn other_input_goes_to_root() {
        let registry = registry();
        for input in ["", "clip", "firefox", "clipper x", "launch x"] {
            assert_eq!(
                registry.route(input),
                Route {
                    command: "launch",
                    args: input
                }
            );
        }
    }
}
