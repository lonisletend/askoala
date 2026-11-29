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
    /// Populate the query from the current primary selection (or clipboard
    /// fallback) on the daemon side before opening the window.
    #[serde(default)]
    pub use_selection: bool,
}

impl CommandRequest {
    #[must_use]
    pub fn show(plugin: Option<String>, query: Option<String>) -> Self {
        Self {
            action: WindowAction::Show,
            plugin,
            query,
            use_selection: false,
        }
    }

    #[must_use]
    pub fn hide() -> Self {
        Self {
            action: WindowAction::Hide,
            plugin: None,
            query: None,
            use_selection: false,
        }
    }

    #[must_use]
    pub fn toggle(plugin: Option<String>, query: Option<String>) -> Self {
        Self {
            action: WindowAction::Toggle,
            plugin,
            query,
            use_selection: false,
        }
    }

    #[must_use]
    pub fn invoke(plugin: String, query: Option<String>) -> Self {
        Self {
            action: WindowAction::Invoke,
            plugin: Some(plugin),
            query,
            use_selection: false,
        }
    }

    #[must_use]
    pub const fn with_selection(mut self, use_selection: bool) -> Self {
        self.use_selection = use_selection;
        self
    }
}
