use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum WindowAction {
    Show,
    Hide,
    Toggle,
    Invoke,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct CommandRequest {
    pub action: WindowAction,
    pub plugin: Option<String>,
    pub query: Option<String>,
}

impl CommandRequest {
    #[must_use]
    pub fn show(plugin: Option<String>, query: Option<String>) -> Self {
        Self {
            action: WindowAction::Show,
            plugin,
            query,
        }
    }

    #[must_use]
    pub fn hide() -> Self {
        Self {
            action: WindowAction::Hide,
            plugin: None,
            query: None,
        }
    }

    #[must_use]
    pub fn toggle(plugin: Option<String>, query: Option<String>) -> Self {
        Self {
            action: WindowAction::Toggle,
            plugin,
            query,
        }
    }

    #[must_use]
    pub fn invoke(plugin: String, query: Option<String>) -> Self {
        Self {
            action: WindowAction::Invoke,
            plugin: Some(plugin),
            query,
        }
    }
}
