//! Items other commands add to the root search, e.g. quicklinks.
//!
//! A source owns its items: launch indexes and ranks them next to apps and
//! commands, and hands their actions and forms back to the source.

use std::path::PathBuf;

use askoala_core::{
    provider::{ActionOutcome, FormOutcome},
    view::{Action, FormValues},
};

/// One searchable item from a [`RootSource`].
#[derive(Clone, Debug, PartialEq)]
pub struct RootEntry {
    /// Starts with the source's [`RootSource::prefix`]; also the item id.
    pub key: String,
    pub name: String,
    pub subtitle: Option<String>,
    /// Optional image file (e.g. cached favicon); falls back to `glyph`.
    pub icon: Option<PathBuf>,
    pub glyph: Option<String>,
    /// Searched after the name.
    pub terms: Vec<String>,
    /// Short label on the right, e.g. "Quicklink".
    pub accessory: String,
    /// The first runs on Enter. Provider actions and forms go back to the
    /// source; form ids must also start with the prefix.
    pub actions: Vec<Action>,
}

pub trait RootSource: Send + Sync {
    /// Prefix of every key and form id this source produces.
    fn prefix(&self) -> &str;

    /// Changes whenever [`Self::entries`] would return something else; launch
    /// reindexes then. Called on every query, so keep it cheap.
    fn version(&self) -> u64;

    fn entries(&self) -> Vec<RootEntry>;

    /// Extra entries for the whole typed text, e.g. `gh askoala` for a
    /// link with a `{query}` placeholder. Shown first, unranked.
    fn argument_entries(&self, _input: &str) -> Vec<RootEntry> {
        Vec::new()
    }

    /// Runs a provider action of one of this source's entries. Launch
    /// records a use when it returns `CloseWindow`.
    fn invoke(&self, key: &str, action_id: &str) -> ActionOutcome;

    /// Key a use of `key` counts for; an entry carrying a typed argument
    /// should count for its plain entry.
    fn usage_key(&self, key: &str) -> String {
        key.to_owned()
    }

    fn submit(&self, form_id: &str, values: &FormValues) -> FormOutcome;
}
