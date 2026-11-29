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
    /// Opens a form; submitting it calls the provider's `submit`.
    Form { form: Form },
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
    pub fn form(id: impl Into<String>, title: impl Into<String>, form: Form) -> Self {
        Self {
            id: id.into(),
            title: title.into(),
            kind: ActionKind::Form { form },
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
    /// Optional image file shown above `body` in the detail pane.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub image: Option<PathBuf>,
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
    /// Keep the detail body scrolled to the bottom whenever its text changes
    /// (e.g. multi-turn streaming chat).
    #[serde(default)]
    pub auto_scroll_bottom: bool,
}

/// A form the host renders and validates the basics of (required fields);
/// the provider checks the rest in `submit`. A form without fields is a
/// confirmation dialog.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Form {
    /// Passed back to `submit`; providers encode what the form edits here,
    /// e.g. `edit:<id>`.
    pub id: String,
    pub title: String,
    /// Shown above the fields.
    pub description: Option<String>,
    pub fields: Vec<FormField>,
    /// Label of the submit button, e.g. "Save" or "Delete".
    pub submit_title: String,
    /// Marks the submit button as destructive.
    pub destructive: bool,
    /// Optional secondary action button shown beside submit (e.g. "Test").
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub secondary_title: Option<String>,
    /// Form id passed to `submit` when the secondary button is triggered.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub secondary_id: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct FormField {
    pub id: String,
    pub label: String,
    #[serde(flatten)]
    pub kind: FieldKind,
    #[serde(default)]
    pub required: bool,
    /// Help shown under the field.
    #[serde(default)]
    pub info: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum FieldKind {
    /// Single-line text.
    Text {
        #[serde(default)]
        value: String,
        #[serde(default)]
        placeholder: String,
    },
    /// Masked single-line text. The current value is never sent; the
    /// placeholder says whether one is stored.
    Password {
        #[serde(default)]
        placeholder: String,
    },
    Checkbox {
        #[serde(default)]
        value: bool,
    },
    /// One of `options`; `value` is an option's `value`.
    Select {
        options: Vec<SelectOption>,
        #[serde(default)]
        value: String,
    },
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct SelectOption {
    pub value: String,
    pub title: String,
}

impl FormField {
    #[must_use]
    pub fn text(id: impl Into<String>, label: impl Into<String>, value: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            kind: FieldKind::Text {
                value: value.into(),
                placeholder: String::new(),
            },
            required: false,
            info: None,
        }
    }

    #[must_use]
    pub fn placeholder(mut self, text: impl Into<String>) -> Self {
        if let FieldKind::Text { placeholder, .. } = &mut self.kind {
            *placeholder = text.into();
        }
        self
    }

    #[must_use]
    pub fn required(mut self) -> Self {
        self.required = true;
        self
    }

    #[must_use]
    pub fn info(mut self, text: impl Into<String>) -> Self {
        self.info = Some(text.into());
        self
    }
}

/// What the user entered: text for text and select fields, a bool for
/// checkboxes.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum FieldValue {
    Bool(bool),
    Text(String),
}

impl FieldValue {
    #[must_use]
    pub fn as_text(&self) -> &str {
        match self {
            Self::Text(text) => text,
            Self::Bool(_) => "",
        }
    }

    #[must_use]
    pub fn as_bool(&self) -> bool {
        matches!(self, Self::Bool(true))
    }
}

/// Submitted values by field id.
pub type FormValues = std::collections::BTreeMap<String, FieldValue>;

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
