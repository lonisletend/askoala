//! Launcher session state, independent of GPUI so it can be unit-tested.
//!
//! The UI forwards user input here and performs the returned [`Effect`];
//! provider results come back through [`Session::apply`].

use std::sync::Arc;

use crate::{
    provider::{ArgumentMode, CommandInfo},
    router::Registry,
    view::{Action, ActionKind, Form, ListItem, Status, View, ViewUpdate},
};

/// Work the UI must do after a session change.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Effect {
    None,
    /// Run `command` with `args`; older queries are cancelled.
    Query {
        command: String,
        args: String,
        query_id: u64,
    },
    RunProviderAction {
        command: String,
        item_id: String,
        action_id: String,
    },
    CopyText(String),
    /// Show `form` for `command`; its submit goes to that provider.
    OpenForm {
        command: String,
        form: Form,
    },
    /// Hide the launcher.
    Close,
}

pub struct Session {
    registry: Arc<Registry>,
    input: String,
    /// Command entered explicitly (Enter, Tab or `--plugin`); the input is
    /// then its argument and aliases are not parsed.
    locked: Option<String>,
    query_id: u64,
    command: String,
    view: Option<View>,
    view_query_id: u64,
    status: Status,
    needs_argument: bool,
    selected: usize,
    action_cursor: Option<usize>,
}

impl Session {
    #[must_use]
    pub fn new(registry: Arc<Registry>) -> Self {
        let command = registry.root().to_owned();
        Self {
            registry,
            input: String::new(),
            locked: None,
            query_id: 0,
            command,
            view: None,
            view_query_id: 0,
            status: Status::Ready,
            needs_argument: false,
            selected: 0,
            action_cursor: None,
        }
    }

    #[must_use]
    pub fn input(&self) -> &str {
        &self.input
    }

    /// The newest query; results for any other id are stale.
    #[must_use]
    pub fn query_id(&self) -> u64 {
        self.query_id
    }

    /// Command the current input is routed to.
    #[must_use]
    pub fn command(&self) -> Option<&CommandInfo> {
        self.registry.get(&self.command)
    }

    #[must_use]
    pub fn locked_command(&self) -> Option<&CommandInfo> {
        self.locked.as_deref().and_then(|id| self.registry.get(id))
    }

    #[must_use]
    pub fn view(&self) -> Option<&View> {
        self.view.as_ref()
    }

    #[must_use]
    pub fn status(&self) -> &Status {
        &self.status
    }

    /// The visible results belong to an older query of the same command.
    #[must_use]
    pub fn is_stale(&self) -> bool {
        self.view.is_some() && self.view_query_id != self.query_id
    }

    #[must_use]
    pub fn needs_argument(&self) -> bool {
        self.needs_argument
    }

    #[must_use]
    pub fn selected(&self) -> usize {
        self.selected
    }

    #[must_use]
    pub fn action_cursor(&self) -> Option<usize> {
        self.action_cursor
    }

    #[must_use]
    pub fn items(&self) -> &[ListItem] {
        match &self.view {
            Some(View::List(list)) => &list.items,
            _ => &[],
        }
    }

    #[must_use]
    pub fn selected_item(&self) -> Option<&ListItem> {
        self.items().get(self.selected)
    }

    /// Actions of the selected item, or of a detail view.
    #[must_use]
    pub fn actions(&self) -> &[Action] {
        match &self.view {
            Some(View::List(_)) => self.selected_item().map_or(&[], |item| &item.actions),
            Some(View::Detail(detail)) => &detail.actions,
            None => &[],
        }
    }

    /// Starts the query for the current input, e.g. when a window opens.
    pub fn start(&mut self) -> Effect {
        self.query()
    }

    pub fn set_input(&mut self, text: &str) -> Effect {
        if text == self.input {
            return Effect::None;
        }
        text.clone_into(&mut self.input);
        self.query()
    }

    /// Re-runs the current query, keeping the visible results as stale.
    pub fn refresh(&mut self) -> Effect {
        self.query()
    }

    /// Clears the argument but stays in the command: a locked command keeps
    /// its lock, a typed alias (`plugin /path`) keeps `plugin `.
    pub fn clear_arguments(&mut self) -> Effect {
        if self.locked.is_some() {
            self.input.clear();
        } else {
            let args = self.registry.route(&self.input).args.len();
            let keep = self.input.len() - args;
            self.input.truncate(keep);
        }
        self.query()
    }

    /// Applies a provider update. Returns false for stale updates.
    pub fn apply(&mut self, update: ViewUpdate) -> bool {
        if update.query_id != self.query_id {
            return false;
        }
        if let Some(view) = update.view {
            if self.view_query_id != self.query_id {
                self.selected = 0;
                self.action_cursor = None;
            }
            self.view = Some(view);
            self.view_query_id = self.query_id;
            self.selected = self.selected.min(self.items().len().saturating_sub(1));
        }
        self.status = update.status;
        true
    }

    /// Moves within the action panel when it is open, otherwise the list.
    pub fn move_selection(&mut self, delta: isize) {
        let (position, len) = match self.action_cursor {
            Some(cursor) => (cursor, self.actions().len()),
            None => (self.selected, self.items().len()),
        };
        if len == 0 {
            return;
        }
        let target = position.saturating_add_signed(delta).min(len - 1);
        match &mut self.action_cursor {
            Some(cursor) => *cursor = target,
            None => self.selected = target,
        }
    }

    pub fn select(&mut self, index: usize) {
        if index < self.items().len() {
            self.selected = index;
            self.action_cursor = None;
        }
    }

    pub fn toggle_actions(&mut self) {
        self.action_cursor = if self.action_cursor.is_none() && !self.actions().is_empty() {
            Some(0)
        } else {
            None
        };
    }

    /// Enter: the highlighted action in the panel, else the primary action.
    pub fn confirm(&mut self) -> Effect {
        let index = self.action_cursor.unwrap_or(0);
        match self.actions().get(index).cloned() {
            Some(action) => self.run(&action),
            None => Effect::None,
        }
    }

    /// Tab: enter the command the selected item points to.
    pub fn tab(&mut self) -> Effect {
        let action = self
            .actions()
            .iter()
            .find(|action| matches!(action.kind, ActionKind::OpenCommand { .. }))
            .cloned();
        action.map_or(Effect::None, |action| self.run(&action))
    }

    pub fn run(&mut self, action: &Action) -> Effect {
        self.action_cursor = None;
        match &action.kind {
            ActionKind::OpenCommand { command } => self.enter_command(&command.clone(), ""),
            ActionKind::CopyText { text } => Effect::CopyText(text.clone()),
            ActionKind::Form { form } => Effect::OpenForm {
                command: self.command.clone(),
                form: form.clone(),
            },
            ActionKind::Provider => Effect::RunProviderAction {
                command: self.command.clone(),
                item_id: self
                    .selected_item()
                    .map(|item| item.id.clone())
                    .unwrap_or_default(),
                action_id: action.id.clone(),
            },
        }
    }

    pub fn enter_command(&mut self, id: &str, args: &str) -> Effect {
        if self.registry.get(id).is_none() {
            return Effect::None;
        }
        self.locked = (id != self.registry.root()).then(|| id.to_owned());
        args.clone_into(&mut self.input);
        self.query()
    }

    /// Backspace on an empty input: back from an entered command to the
    /// root search. Does nothing at the root.
    pub fn leave_command(&mut self) -> Effect {
        if self.locked.take().is_none() {
            return Effect::None;
        }
        self.input.clear();
        self.query()
    }

    /// Escape closes the action panel, then leaves a locked command, then
    /// hides the window.
    pub fn escape(&mut self) -> Effect {
        if self.action_cursor.take().is_some() {
            return Effect::None;
        }
        if self.locked.take().is_some() {
            self.input.clear();
            return self.query();
        }
        Effect::Close
    }

    /// Applies a CLI request: `--plugin` locks the command, `--query` sets
    /// the input.
    pub fn apply_request(&mut self, plugin: Option<&str>, query: Option<&str>) -> Effect {
        match (plugin, query) {
            (Some(plugin), query) => self.enter_command(plugin, query.unwrap_or("")),
            (None, Some(query)) => {
                query.clone_into(&mut self.input);
                self.query()
            }
            (None, None) => Effect::None,
        }
    }

    fn query(&mut self) -> Effect {
        let (command, args) = if let Some(command) = &self.locked {
            (command.clone(), self.input.clone())
        } else {
            let route = self.registry.route(&self.input);
            (route.command.to_owned(), route.args.to_owned())
        };
        self.query_id += 1;
        self.action_cursor = None;
        if command != self.command {
            // Results of another command must not show up as stale.
            self.view = None;
            self.selected = 0;
            command.clone_into(&mut self.command);
        }
        let required = self
            .registry
            .get(&command)
            .is_some_and(|info| info.argument_mode == ArgumentMode::Required);
        if required && args.trim().is_empty() {
            self.needs_argument = true;
            self.view = None;
            self.status = Status::Ready;
            return Effect::None;
        }
        self.needs_argument = false;
        self.status = Status::Loading;
        Effect::Query {
            command,
            args,
            query_id: self.query_id,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::{Effect, Session};
    use crate::{
        provider::{ArgumentMode, CommandInfo},
        router::Registry,
        view::{Action, ListItem, ListView, Status, View, ViewUpdate},
    };

    fn session() -> Session {
        let command = |id: &str, alias: &str, mode| CommandInfo {
            id: id.to_owned(),
            name: id.to_owned(),
            aliases: vec![alias.to_owned()],
            argument_mode: mode,
            ..CommandInfo::default()
        };
        Session::new(Arc::new(Registry::new(
            "launch",
            vec![
                command("launch", "l", ArgumentMode::Optional),
                command("clip-stack", "clip", ArgumentMode::Optional),
                command("echo", "echo", ArgumentMode::Required),
            ],
        )))
    }

    fn list(titles: &[&str]) -> View {
        View::List(ListView {
            items: titles
                .iter()
                .map(|title| ListItem {
                    id: (*title).to_owned(),
                    title: (*title).to_owned(),
                    actions: vec![Action::copy(*title), Action::open_command("clip-stack")],
                    ..ListItem::default()
                })
                .collect(),
            ..ListView::default()
        })
    }

    fn ready(query_id: u64, titles: &[&str]) -> ViewUpdate {
        ViewUpdate {
            query_id,
            view: Some(list(titles)),
            status: Status::Ready,
        }
    }

    fn query_id(effect: &Effect) -> u64 {
        let Effect::Query { query_id, .. } = effect else {
            panic!("expected a query, got {effect:?}");
        };
        *query_id
    }

    #[test]
    fn stale_results_never_replace_newer_ones() {
        let mut session = session();
        let first = query_id(&session.set_input("f"));
        let second = query_id(&session.set_input("fi"));
        assert!(session.apply(ready(second, &["firefox"])));
        assert!(!session.apply(ready(first, &["files", "fonts"])));
        assert_eq!(session.items().len(), 1);
        assert_eq!(session.items()[0].title, "firefox");
    }

    #[test]
    fn previous_results_stay_visible_as_stale_while_loading() {
        let mut session = session();
        let first = query_id(&session.set_input("f"));
        session.apply(ready(first, &["a", "b", "c"]));
        session.move_selection(2);
        let second = query_id(&session.set_input("fo"));
        assert!(session.is_stale());
        assert_eq!(session.status(), &Status::Loading);
        assert_eq!(session.items().len(), 3);

        session.apply(ViewUpdate {
            query_id: second,
            view: Some(list(&["x"])),
            status: Status::Loading,
        });
        assert!(!session.is_stale());
        assert_eq!(session.selected(), 0, "new query resets selection");
        session.apply(ViewUpdate {
            query_id: second,
            view: None,
            status: Status::Ready,
        });
        assert_eq!(session.status(), &Status::Ready);
        assert_eq!(session.items().len(), 1);
    }

    #[test]
    fn streaming_updates_keep_the_selection() {
        let mut session = session();
        let id = query_id(&session.start());
        session.apply(ViewUpdate {
            query_id: id,
            view: Some(list(&["a", "b"])),
            status: Status::Loading,
        });
        session.move_selection(1);
        session.apply(ready(id, &["a", "b", "c"]));
        assert_eq!(session.selected(), 1);
    }

    #[test]
    fn switching_command_by_alias_drops_the_old_view() {
        let mut session = session();
        let id = query_id(&session.set_input("cl"));
        session.apply(ready(id, &["clock"]));
        let effect = session.set_input("clip foo");
        assert_eq!(
            effect,
            Effect::Query {
                command: "clip-stack".to_owned(),
                args: "foo".to_owned(),
                query_id: 2
            }
        );
        assert!(session.view().is_none());
        assert!(!session.is_stale());
    }

    #[test]
    fn selection_and_actions_are_clamped() {
        let mut session = session();
        let id = query_id(&session.start());
        session.apply(ready(id, &["a", "b"]));
        session.move_selection(-3);
        assert_eq!(session.selected(), 0);
        session.move_selection(10);
        assert_eq!(session.selected(), 1);

        session.toggle_actions();
        assert_eq!(session.action_cursor(), Some(0));
        session.move_selection(5);
        assert_eq!(session.action_cursor(), Some(1));
        assert_eq!(session.selected(), 1, "list selection unchanged");
    }

    #[test]
    fn confirm_runs_primary_or_highlighted_action() {
        let mut session = session();
        let id = query_id(&session.start());
        session.apply(ready(id, &["a"]));
        assert_eq!(session.confirm(), Effect::CopyText("a".to_owned()));

        session.toggle_actions();
        session.move_selection(1);
        let effect = session.confirm();
        assert!(matches!(effect, Effect::Query { ref command, .. } if command == "clip-stack"));
        assert_eq!(
            session.locked_command().map(|c| c.id.as_str()),
            Some("clip-stack")
        );
    }

    #[test]
    fn escape_unwinds_actions_then_command_then_closes() {
        let mut session = session();
        let id = query_id(&session.start());
        session.apply(ready(id, &["a"]));
        session.tab();
        let id = session.query_id();
        session.apply(ready(id, &["entry"]));
        session.toggle_actions();

        assert_eq!(session.escape(), Effect::None);
        assert_eq!(session.action_cursor(), None);
        assert!(
            matches!(session.escape(), Effect::Query { ref command, .. } if command == "launch")
        );
        assert!(session.locked_command().is_none());
        assert_eq!(session.input(), "");
        assert_eq!(session.escape(), Effect::Close);
    }

    #[test]
    fn locked_command_takes_raw_input_without_alias_parsing() {
        let mut session = session();
        session.apply_request(Some("clip-stack"), Some("x"));
        let effect = session.set_input("echo hi");
        assert!(matches!(
            effect,
            Effect::Query { ref command, ref args, .. } if command == "clip-stack" && args == "echo hi"
        ));
    }

    #[test]
    fn required_argument_waits_for_input() {
        let mut session = session();
        assert_eq!(session.set_input("echo "), Effect::None);
        assert!(session.needs_argument());
        let stale = session.query_id() - 1;
        assert!(!session.apply(ready(stale, &["late"])));
        assert!(matches!(session.set_input("echo hi"), Effect::Query { .. }));
        assert!(!session.needs_argument());
    }

    #[test]
    fn unknown_plugin_request_is_ignored() {
        let mut session = session();
        assert_eq!(session.apply_request(Some("missing"), None), Effect::None);
        assert!(session.locked_command().is_none());
    }

    #[test]
    fn clearing_arguments_keeps_the_command() {
        let mut session = session();
        session.set_input("clip /tmp/pkg.tar.gz");
        assert!(matches!(
            session.clear_arguments(),
            Effect::Query { ref command, ref args, .. } if command == "clip-stack" && args.is_empty()
        ));
        assert_eq!(session.input(), "clip ");

        session.enter_command("clip-stack", "/tmp/pkg");
        session.clear_arguments();
        assert_eq!(session.input(), "");
        assert_eq!(session.locked_command().unwrap().id, "clip-stack");

        session.escape();
        session.set_input("firefox");
        session.clear_arguments();
        assert_eq!(session.input(), "", "root search clears entirely");
    }

    #[test]
    fn backspace_on_empty_input_leaves_the_command() {
        let mut session = session();
        assert_eq!(session.leave_command(), Effect::None, "root stays");
        session.enter_command("echo", "");
        assert!(session.needs_argument());
        assert!(matches!(
            session.leave_command(),
            Effect::Query { ref command, .. } if command == "launch"
        ));
        assert!(session.locked_command().is_none());
        assert!(!session.needs_argument());
    }
}
