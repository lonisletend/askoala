//! In-process provider interface (`docs/design.md` section 6.4).
//!
//! Built-in commands implement [`Provider`] directly; P3 adapts external
//! plugin processes to the same trait.

use std::{
    collections::BTreeMap,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};

use crate::{
    router::Registry,
    view::{FormValues, Icon, Status, View, ViewUpdate},
};

pub use askoala_protocol::ArgumentMode;

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct CommandInfo {
    /// Stable identifier, also accepted as an alias.
    pub id: String,
    pub name: String,
    pub description: String,
    pub aliases: Vec<String>,
    pub argument_mode: ArgumentMode,
    pub icon: Option<Icon>,
}

impl CommandInfo {
    #[must_use]
    pub fn matches(&self, token: &str) -> bool {
        self.id == token || self.aliases.iter().any(|alias| alias == token)
    }
}

/// What the host does after a provider action.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ActionOutcome {
    CloseWindow,
    KeepOpen,
    /// Re-run the current query.
    Refresh,
    /// Clear the command's argument, keeping the command, and query again;
    /// e.g. after installing from a typed path.
    ClearArguments,
}

/// Result of submitting a form. Errors by field id (`""` for the form) or an
/// inline `notice` keep it open; otherwise it closes and `outcome` applies.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FormOutcome {
    pub outcome: ActionOutcome,
    pub errors: BTreeMap<String, String>,
    /// Inline success/info banner shown inside the form while keeping it open.
    pub notice: Option<String>,
}

impl FormOutcome {
    #[must_use]
    pub fn done(outcome: ActionOutcome) -> Self {
        Self {
            outcome,
            errors: BTreeMap::new(),
            notice: None,
        }
    }

    /// Keeps the form open with `message` on `field` (`""` for the form).
    #[must_use]
    pub fn error(field: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            outcome: ActionOutcome::KeepOpen,
            errors: BTreeMap::from([(field.into(), message.into())]),
            notice: None,
        }
    }

    /// Keeps the form open and displays an inline success notice at the top.
    #[must_use]
    pub fn notice(message: impl Into<String>) -> Self {
        Self {
            outcome: ActionOutcome::KeepOpen,
            errors: BTreeMap::new(),
            notice: Some(message.into()),
        }
    }
}

type Sink = Arc<dyn Fn(ViewUpdate) + Send + Sync>;

/// Handle for one query. Cancelled as soon as a newer query starts.
#[derive(Clone)]
pub struct QueryContext {
    query_id: u64,
    latest: Arc<AtomicU64>,
    sink: Sink,
}

impl QueryContext {
    #[must_use]
    pub fn new(query_id: u64, latest: Arc<AtomicU64>, sink: Sink) -> Self {
        Self {
            query_id,
            latest,
            sink,
        }
    }

    #[must_use]
    pub fn query_id(&self) -> u64 {
        self.query_id
    }

    /// Long-running providers should poll this and stop early.
    #[must_use]
    pub fn is_cancelled(&self) -> bool {
        self.latest.load(Ordering::Acquire) != self.query_id
    }

    /// Sends an update unless the query was cancelled. Returns whether it was sent.
    #[allow(
        clippy::must_use_candidate,
        reason = "providers usually ignore the result"
    )]
    pub fn send(&self, view: Option<View>, status: Status) -> bool {
        if self.is_cancelled() {
            return false;
        }
        (self.sink)(ViewUpdate {
            query_id: self.query_id,
            view,
            status,
        });
        true
    }
}

/// A command backed by Rust code in the host process.
///
/// `query` runs on a background thread and may block; it reports results
/// through `cx`, possibly several times.
pub trait Provider: Send + Sync {
    fn info(&self) -> CommandInfo;

    fn query(&self, query: &str, cx: &QueryContext);

    /// Runs an action of kind `ActionKind::Provider`.
    fn invoke(&self, _item_id: &str, _action_id: &str) -> ActionOutcome {
        ActionOutcome::CloseWindow
    }

    /// Handles a submitted form from an `ActionKind::Form` action.
    fn submit(&self, _form_id: &str, _values: &FormValues) -> FormOutcome {
        FormOutcome::error("", "This command does not accept forms")
    }
}

/// Providers indexed by command, with the routing registry built from them.
pub struct ProviderSet {
    registry: Arc<Registry>,
    providers: Vec<Arc<dyn Provider>>,
}

impl ProviderSet {
    /// # Panics
    ///
    /// Panics when no provider has the `root` command id.
    #[must_use]
    pub fn new(root: &str, providers: Vec<Arc<dyn Provider>>) -> Self {
        let commands = providers.iter().map(|provider| provider.info()).collect();
        Self {
            registry: Arc::new(Registry::new(root, commands)),
            providers,
        }
    }

    #[must_use]
    pub fn registry(&self) -> &Arc<Registry> {
        &self.registry
    }

    #[must_use]
    pub fn get(&self, command: &str) -> Option<&Arc<dyn Provider>> {
        self.registry
            .commands()
            .iter()
            .position(|info| info.id == command)
            .map(|index| &self.providers[index])
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    };

    use super::QueryContext;
    use crate::view::Status;

    #[test]
    fn stops_sending_once_a_newer_query_starts() {
        let latest = Arc::new(AtomicU64::new(1));
        let received = Arc::new(Mutex::new(Vec::new()));
        let sink_received = Arc::clone(&received);
        let cx = QueryContext::new(
            1,
            Arc::clone(&latest),
            Arc::new(move |update| sink_received.lock().unwrap().push(update.query_id)),
        );
        assert!(cx.send(None, Status::Loading));
        latest.store(2, Ordering::Release);
        assert!(cx.is_cancelled());
        assert!(!cx.send(None, Status::Ready));
        assert_eq!(*received.lock().unwrap(), [1]);
    }
}
