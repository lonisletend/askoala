//! Declarative views that providers return and the host renders
//! (`docs/design.md` section 6.4). Built-in providers use them directly and
//! external plugins send them over the protocol unchanged.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Icon {
    /// One or two characters drawn in a tinted square.
    Glyph(String),
    /// Raster or SVG file on disk.
    File(PathBuf),
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActionKind {
    /// Enter another command, e.g. from a launch result.
    OpenCommand { command: String },
    /// Copy text to the clipboard and close the window.
    CopyText { text: String },
    /// Handled by the provider's `invoke`.
    Provider,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Action {
    pub id: String,
    pub title: String,
    pub kind: ActionKind,
}

impl Action {
    #[must_use]
    pub fn provider(id: impl Into<String>, title: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            title: title.into(),
            kind: ActionKind::Provider,
        }
    }

    #[must_use]
    pub fn copy(text: impl Into<String>) -> Self {
        Self {
            id: "copy".to_owned(),
            title: "Copy to Clipboard".to_owned(),
            kind: ActionKind::CopyText { text: text.into() },
        }
    }

    #[must_use]
    pub fn open_command(command: impl Into<String>) -> Self {
        Self {
            id: "open-command".to_owned(),
            title: "Open Command".to_owned(),
            kind: ActionKind::OpenCommand {
                command: command.into(),
            },
        }
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Detail {
    /// Plain text; wrapped by the host.
    pub body: String,
    pub metadata: Vec<(String, String)>,
}

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ListItem {
    pub id: String,
    pub title: String,
    pub subtitle: Option<String>,
    pub icon: Option<Icon>,
    /// Short labels shown on the right of the row.
    pub accessories: Vec<String>,
    /// Shown in the side pane when the list enables `show_detail`.
    pub detail: Option<Detail>,
    /// The first action is the primary one, run by Enter.
    pub actions: Vec<Action>,
}

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ListView {
    pub items: Vec<ListItem>,
    /// Replaces the default "No results" text.
    pub empty_text: Option<String>,
    /// Split the body into list and detail pane.
    pub show_detail: bool,
}

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct DetailView {
    pub title: String,
    pub detail: Detail,
    pub actions: Vec<Action>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum View {
    List(ListView),
    Detail(DetailView),
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    /// More updates for this query will follow.
    Loading,
    Ready,
    Error(String),
}

/// One provider message. A query may produce several; only the last carries
/// a non-loading status.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ViewUpdate {
    pub query_id: u64,
    /// `None` keeps the previous view, e.g. for a status-only update.
    pub view: Option<View>,
    pub status: Status,
}
