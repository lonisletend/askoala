mod form;
mod icons;
mod markdown;
mod shortcuts;
mod text_input;
pub mod theme;

pub use shortcuts::{COMMAND_ID as SHORTCUTS_COMMAND_ID, ShortcutsProvider};

use std::{
    cell::Cell,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    thread,
    time::Instant,
};

use askoala_core::{
    CommandRequest,
    provider::{ActionOutcome, FormOutcome, ProviderSet, QueryContext},
    session::{Effect, Session},
    view::{Action, Detail, DetailView, Form, Icon, ListItem, Status, View, ViewUpdate},
};
use futures::{StreamExt, channel::mpsc};
use gpui::{
    AnyElement, App, Bounds, BoxShadow, ClipboardItem, Context, Entity, EventEmitter, FocusHandle,
    Focusable, Hsla, ImageSource, MouseButton, ObjectFit, Render, ScrollHandle, ScrollStrategy,
    SharedString, Subscription, UniformListScrollHandle, Window, WindowBackgroundAppearance,
    WindowBounds, WindowDecorations, WindowHandle, WindowKind, WindowOptions, actions, div, hsla,
    img, point, prelude::*, px, size, uniform_list,
};
use tracing::{debug, warn};

use form::{FormEvent, FormPage};
use text_input::{BackspaceOnEmpty, InputChanged, TextInput};

pub const APP_ID: &str = "com.lonestack.askoala";
/// Fixed size: a Wayland client that resizes triggers a new configure and the
/// layout jumps (docs/design.md section 5.1).
const WINDOW_WIDTH: f32 = 720.0;
const WINDOW_HEIGHT: f32 = 460.0;
/// Transparent padding around the panel so its drop shadow is never clipped.
const SHADOW_MARGIN_X: f32 = 6.0;
const SHADOW_MARGIN_TOP: f32 = 4.0;
const SHADOW_MARGIN_BOTTOM: f32 = 8.0;
const HEADER_HEIGHT: f32 = 56.0;
const FOOTER_HEIGHT: f32 = 36.0;
const ROW_HEIGHT: f32 = 44.0;
const PAGE_ROWS: isize = 8;
const ROOT_PLACEHOLDER: &str = "Search applications and commands";

actions!(
    askoala_launcher,
    [
        Dismiss,
        SelectNext,
        SelectPrevious,
        PageDown,
        PageUp,
        Confirm,
        ToggleActions,
        EnterCommand,
        Refresh,
        ShowShortcuts,
    ]
);

/// Emitted when the window should go away; the daemon then destroys it.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LauncherEvent {
    /// Escape with nothing left to unwind.
    Dismissed,
    /// Another window took focus and `hide_on_focus_loss` is enabled.
    FocusLost,
    /// An action finished and asked to close the window.
    ActionDone,
}

/// Per-window settings chosen by the daemon.
#[derive(Clone)]
pub struct LauncherOptions {
    /// Diagnostic label shown in the footer.
    pub backend: SharedString,
    pub hide_on_focus_loss: bool,
    /// Hide the results list at root until the user starts typing.
    pub compact_mode: bool,
    pub providers: Arc<ProviderSet>,
}

/// Messages from provider threads to the UI thread.
enum Incoming {
    Update(ViewUpdate),
    Outcome(ActionOutcome),
    Submitted(FormOutcome),
}

/// A form opened by an action; Escape returns to the list.
struct OpenForm {
    page: Entity<FormPage>,
    command: String,
    _events: Subscription,
}

#[allow(
    clippy::struct_excessive_bools,
    reason = "independent UI flags, not a state machine"
)]
pub struct LauncherView {
    input: Entity<TextInput>,
    session: Session,
    providers: Arc<ProviderSet>,
    /// Newest query id, read by provider threads to stop early.
    latest: Arc<AtomicU64>,
    events: mpsc::UnboundedSender<Incoming>,
    list_scroll: UniformListScrollHandle,
    detail_scroll: ScrollHandle,
    backend: SharedString,
    compact_mode: bool,
    was_active: bool,
    /// Provider actions still running on background threads.
    running_actions: usize,
    /// Newest query and when it started, for latency logs.
    query_started: Cell<Option<(u64, Instant)>>,
    /// When the view was created; the first frame logs the time since.
    opened: Instant,
    painted: bool,
    /// Focus was lost while an action ran. Opening an app takes focus before
    /// `invoke` returns, so the outcome decides how the window closes.
    focus_lost_during_action: bool,
    form: Option<OpenForm>,
    /// Move focus on the next frame: to the form after it opens, back to
    /// the input after it closes.
    refocus: bool,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<LauncherEvent> for LauncherView {}

impl LauncherView {
    #[must_use]
    pub fn new(options: &LauncherOptions, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let input = cx.new(|cx| TextInput::new(ROOT_PLACEHOLDER, cx));
        let mut subscriptions = vec![
            cx.subscribe_in(
                &input,
                window,
                |view, input, _: &InputChanged, _window, cx| {
                    let text = input.read(cx).text();
                    let effect = view.session.set_input(&text);
                    view.perform(effect, cx);
                },
            ),
            cx.subscribe_in(
                &input,
                window,
                |view, _input, _: &BackspaceOnEmpty, _window, cx| {
                    let effect = view.session.leave_command();
                    view.perform(effect, cx);
                },
            ),
        ];
        if options.hide_on_focus_loss {
            subscriptions.push(cx.observe_window_activation(window, |view, window, cx| {
                // Only a window that was focused can lose focus; this ignores
                // the inactive state before the compositor first activates it.
                if window.is_window_active() {
                    view.was_active = true;
                } else if view.was_active {
                    view.was_active = false;
                    if view.form.is_some() {
                        // Keep the window open while a form is shown so users
                        // can switch away to copy URLs, API keys, etc.
                    } else if view.running_actions > 0 {
                        view.focus_lost_during_action = true;
                    } else {
                        cx.emit(LauncherEvent::FocusLost);
                    }
                }
            }));
        }

        let (events, mut receiver) = mpsc::unbounded();
        cx.spawn(async move |view, cx| {
            while let Some(event) = receiver.next().await {
                let applied = view.update(cx, |view, cx| match event {
                    Incoming::Update(update) => {
                        let (query_id, done) = (update.query_id, update.status != Status::Loading);
                        let prev_body = match view.session.view() {
                            Some(View::Detail(detail)) => Some(detail.detail.body.clone()),
                            _ => None,
                        };
                        if view.session.apply(update) {
                            if let Some(View::Detail(detail)) = view.session.view()
                                && detail.auto_scroll_bottom
                                && prev_body.as_deref() != Some(detail.detail.body.as_str())
                            {
                                view.detail_scroll.scroll_to_bottom();
                            }
                            cx.notify();
                        }
                        if done
                            && let Some((started_id, started)) = view.query_started.get()
                            && started_id == query_id
                        {
                            view.query_started.set(None);
                            debug!(
                                query_id,
                                command = view.session.command().map(|info| info.id.as_str()),
                                elapsed_us = started.elapsed().as_micros(),
                                "query answered"
                            );
                        }
                    }
                    Incoming::Outcome(outcome) => view.finish_action(outcome, cx),
                    Incoming::Submitted(outcome) => view.finish_submit(outcome, cx),
                });
                if applied.is_err() {
                    break;
                }
            }
        })
        .detach();

        Self {
            input,
            session: Session::new(Arc::clone(options.providers.registry())),
            providers: Arc::clone(&options.providers),
            latest: Arc::new(AtomicU64::new(0)),
            events,
            list_scroll: UniformListScrollHandle::new(),
            detail_scroll: ScrollHandle::new(),
            backend: options.backend.clone(),
            compact_mode: options.compact_mode,
            was_active: false,
            running_actions: 0,
            query_started: Cell::new(None),
            opened: Instant::now(),
            painted: false,
            focus_lost_during_action: false,
            form: None,
            refocus: false,
            _subscriptions: subscriptions,
        }
    }

    /// Current input text, kept by the daemon across window instances.
    #[must_use]
    pub fn query(&self, cx: &App) -> SharedString {
        self.input.read(cx).text()
    }

    /// True while a plugin or settings form page is open.
    #[must_use]
    pub fn has_open_form(&self) -> bool {
        self.form.is_some()
    }

    /// Applies a CLI request to an existing window.
    pub fn apply_request(&mut self, request: &CommandRequest, cx: &mut Context<Self>) {
        if self.form.is_some() && request.plugin.is_none() && request.query.is_none() {
            return;
        }
        let effect = self
            .session
            .apply_request(request.plugin.as_deref(), request.query.as_deref());
        self.perform(effect, cx);
    }

    /// Updates compact mode on an open window after a settings change.
    pub fn set_compact_mode(&mut self, enabled: bool, cx: &mut Context<Self>) {
        if self.compact_mode != enabled {
            self.compact_mode = enabled;
            cx.notify();
        }
    }

    /// True when the list body is collapsed (compact mode at root with empty input).
    fn is_compact(&self) -> bool {
        self.compact_mode
            && self.form.is_none()
            && self.session.locked_command().is_none()
            && self.session.action_cursor().is_none()
            && self.session.input().trim().is_empty()
    }

    /// First query of a new window: the request wins over the saved input.
    fn start(&mut self, saved: &str, request: &CommandRequest, cx: &mut Context<Self>) {
        let effect = match self
            .session
            .apply_request(request.plugin.as_deref(), request.query.as_deref())
        {
            Effect::None if !self.session.needs_argument() => match self.session.set_input(saved) {
                Effect::None => self.session.start(),
                effect => effect,
            },
            effect => effect,
        };
        self.perform(effect, cx);
    }

    pub fn focus(&self, window: &mut Window, cx: &App) {
        if let Some(open) = &self.form {
            open.page.read(cx).focus_if_unfocused(window, cx);
        } else {
            self.input.read(cx).focus(window);
        }
    }

    fn perform(&mut self, effect: Effect, cx: &mut Context<Self>) {
        self.latest
            .store(self.session.query_id(), Ordering::Release);
        match effect {
            Effect::None => {}
            Effect::Query {
                command,
                args,
                query_id,
            } => self.spawn_query(&command, args, query_id),
            Effect::RunProviderAction {
                command,
                item_id,
                action_id,
            } => {
                // External plugins answer over IPC; never block the UI thread.
                if let Some(provider) = self.providers.get(&command).cloned() {
                    let events = self.events.clone();
                    let spawned = thread::Builder::new()
                        .name(format!("askoala-action-{command}"))
                        .spawn(move || {
                            let outcome = provider.invoke(&item_id, &action_id);
                            let _ = events.unbounded_send(Incoming::Outcome(outcome));
                        });
                    match spawned {
                        Ok(_) => self.running_actions += 1,
                        Err(error) => warn!(%error, command, "failed to start provider action"),
                    }
                }
            }
            Effect::CopyText(text) => {
                cx.write_to_clipboard(ClipboardItem::new_string(text));
                cx.emit(LauncherEvent::ActionDone);
            }
            Effect::OpenForm { command, form } => self.open_form(command, form, cx),
            Effect::Close => cx.emit(LauncherEvent::Dismissed),
        }
        self.sync_input(cx);
        self.list_scroll
            .scroll_to_item(self.session.selected(), ScrollStrategy::Top);
        cx.notify();
    }

    fn finish_action(&mut self, outcome: ActionOutcome, cx: &mut Context<Self>) {
        self.running_actions = self.running_actions.saturating_sub(1);
        let focus_lost = self.running_actions == 0 && self.focus_lost_during_action;
        if self.running_actions == 0 {
            self.focus_lost_during_action = false;
        }
        match outcome {
            ActionOutcome::CloseWindow => cx.emit(LauncherEvent::ActionDone),
            _ if focus_lost => cx.emit(LauncherEvent::FocusLost),
            ActionOutcome::KeepOpen => {}
            ActionOutcome::Refresh => {
                let effect = self.session.refresh();
                self.perform(effect, cx);
            }
            ActionOutcome::ClearArguments => {
                let effect = self.session.clear_arguments();
                self.perform(effect, cx);
            }
        }
    }

    fn open_form(&mut self, command: String, form: Form, cx: &mut Context<Self>) {
        // The panel border takes one pixel on each side.
        let page = cx.new(|cx| FormPage::new(form, WINDOW_WIDTH - 2.0, cx));
        let events = cx.subscribe(&page, |view, _page, event: &FormEvent, cx| match event {
            FormEvent::Cancel => view.close_form(cx),
            FormEvent::Submit { form_id, values } => {
                let Some(open) = &view.form else { return };
                let Some(provider) = view.providers.get(&open.command).cloned() else {
                    return;
                };
                let form_id = form_id.clone();
                let values = values.clone();
                let events = view.events.clone();
                let spawned = thread::Builder::new()
                    .name(format!("askoala-form-{}", open.command))
                    .spawn(move || {
                        let outcome = provider.submit(&form_id, &values);
                        let _ = events.unbounded_send(Incoming::Submitted(outcome));
                    });
                match spawned {
                    Ok(_) => view.running_actions += 1,
                    Err(error) => warn!(%error, "failed to submit form"),
                }
            }
        });
        self.form = Some(OpenForm {
            page,
            command,
            _events: events,
        });
        self.refocus = true;
        cx.notify();
    }

    fn close_form(&mut self, cx: &mut Context<Self>) {
        if self.form.take().is_some() {
            self.refocus = true;
            cx.notify();
        }
    }

    /// Errors or an inline notice keep the form open; otherwise it closes and
    /// the outcome runs.
    fn finish_submit(&mut self, outcome: FormOutcome, cx: &mut Context<Self>) {
        if outcome.errors.is_empty() && outcome.notice.is_none() {
            self.close_form(cx);
            self.finish_action(outcome.outcome, cx);
            return;
        }
        self.running_actions = self.running_actions.saturating_sub(1);
        let has_field_errors = outcome.errors.keys().any(|key| !key.is_empty());
        if let Some(open) = &self.form {
            open.page.update(cx, |page, cx| {
                page.show_feedback(outcome.errors, outcome.notice, cx);
            });
            if has_field_errors {
                self.refocus = true;
            }
        }
        cx.notify();
    }

    fn spawn_query(&self, command: &str, args: String, query_id: u64) {
        let Some(provider) = self.providers.get(command).cloned() else {
            warn!(command, "no provider registered for command");
            return;
        };
        self.query_started.set(Some((query_id, Instant::now())));
        let events = self.events.clone();
        let cx = QueryContext::new(
            query_id,
            Arc::clone(&self.latest),
            Arc::new(move |update| {
                let _ = events.unbounded_send(Incoming::Update(update));
            }),
        );
        let spawned = thread::Builder::new()
            .name(format!("askoala-query-{command}"))
            .spawn(move || provider.query(&args, &cx));
        if let Err(error) = spawned {
            warn!(%error, command, "failed to start provider query");
        }
    }

    /// Mirrors session-driven input changes (entering or leaving a command)
    /// into the text field and placeholder.
    fn sync_input(&self, cx: &mut Context<Self>) {
        let wanted = self.session.input().to_owned();
        let placeholder: SharedString = match self.session.locked_command() {
            Some(command) if self.session.needs_argument() => {
                format!("Type an argument for {}", command.name).into()
            }
            Some(command) => command.description.clone().into(),
            None => ROOT_PLACEHOLDER.into(),
        };
        self.input.update(cx, |input, cx| {
            if input.text() != wanted.as_str() {
                input.set_text(wanted, cx);
            }
            input.set_placeholder(placeholder, cx);
        });
    }

    fn select_next(&mut self, _: &SelectNext, _: &mut Window, cx: &mut Context<Self>) {
        if self.form.is_some() {
            return;
        }
        self.move_selection(1, cx);
    }

    fn select_previous(&mut self, _: &SelectPrevious, _: &mut Window, cx: &mut Context<Self>) {
        if self.form.is_some() {
            return;
        }
        self.move_selection(-1, cx);
    }

    fn page_down(&mut self, _: &PageDown, _: &mut Window, cx: &mut Context<Self>) {
        if self.form.is_some() {
            return;
        }
        self.move_selection(PAGE_ROWS, cx);
    }

    fn page_up(&mut self, _: &PageUp, _: &mut Window, cx: &mut Context<Self>) {
        if self.form.is_some() {
            return;
        }
        self.move_selection(-PAGE_ROWS, cx);
    }

    /// Scrolls only when the selection leaves the viewport, and then just
    /// enough to show it at the edge it crossed, like Raycast and VS Code.
    /// In a standalone `DetailView` (with the action menu closed), Up/Down and
    /// PageUp/PageDown scroll the detail body instead.
    fn move_selection(&mut self, delta: isize, cx: &mut Context<Self>) {
        if self.is_compact() {
            return;
        }
        if matches!(self.session.view(), Some(View::Detail(_)))
            && self.session.action_cursor().is_none()
        {
            let step = if delta.abs() > 1 { 240.0 } else { 48.0 };
            let signed = if delta > 0 { -step } else { step };
            let max_y = f32::from(self.detail_scroll.max_offset().height).max(0.0);
            let mut offset = self.detail_scroll.offset();
            let next_y = (f32::from(offset.y) + signed).clamp(-max_y, 0.0);
            offset.y = px(next_y);
            self.detail_scroll.set_offset(offset);
            cx.notify();
            return;
        }
        self.session.move_selection(delta);
        let strategy = if delta > 0 {
            ScrollStrategy::Bottom
        } else {
            ScrollStrategy::Top
        };
        self.list_scroll
            .scroll_to_item(self.session.selected(), strategy);
        cx.notify();
    }

    fn confirm(&mut self, _: &Confirm, _: &mut Window, cx: &mut Context<Self>) {
        if self.form.is_some() || self.is_compact() {
            return;
        }
        let effect = self.session.confirm();
        self.perform(effect, cx);
    }

    fn toggle_actions(&mut self, _: &ToggleActions, _: &mut Window, cx: &mut Context<Self>) {
        if self.form.is_some() || self.is_compact() {
            return;
        }
        self.session.toggle_actions();
        cx.notify();
    }

    fn enter_command(&mut self, _: &EnterCommand, _: &mut Window, cx: &mut Context<Self>) {
        if self.form.is_some() || self.is_compact() {
            return;
        }
        let effect = self.session.tab();
        self.perform(effect, cx);
    }

    fn refresh(&mut self, _: &Refresh, _: &mut Window, cx: &mut Context<Self>) {
        if self.form.is_some() {
            return;
        }
        let effect = self.session.refresh();
        self.perform(effect, cx);
    }

    fn show_shortcuts(&mut self, _: &ShowShortcuts, _: &mut Window, cx: &mut Context<Self>) {
        let effect = self.session.enter_command(shortcuts::COMMAND_ID, "");
        self.perform(effect, cx);
    }

    fn dismiss(&mut self, _: &Dismiss, _: &mut Window, cx: &mut Context<Self>) {
        let effect = self.session.escape();
        self.perform(effect, cx);
    }

    fn render_header(&self, cx: &App) -> impl IntoElement {
        let form_title = self
            .form
            .as_ref()
            .map(|open| open.page.read(cx).title().to_owned());
        let command_name = self
            .session
            .locked_command()
            .or_else(|| self.session.command())
            .map(|command| command.name.clone());
        let badge = (if form_title.is_some() {
            command_name
        } else {
            self.session
                .locked_command()
                .map(|command| command.name.clone())
        })
        .map(|name| {
            let colors = &theme::active().colors;
            div()
                .flex_none()
                .px_2()
                .py_0p5()
                .rounded(px(theme::active().metrics.row_radius - 2.0))
                .bg(colors.badge)
                .text_sm()
                .text_color(colors.badge_text)
                .child(name)
        });
        let main: AnyElement = match form_title {
            Some(title) => div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_size(px(19.0))
                .child(title)
                .into_any_element(),
            None => div()
                .flex_1()
                .min_w_0()
                .child(self.input.clone())
                .into_any_element(),
        };
        div()
            .flex_none()
            .h(px(HEADER_HEIGHT))
            .w_full()
            .px_4()
            .flex()
            .items_center()
            .gap_3()
            .children(badge)
            .child(main)
    }

    /// Two-pixel bar under the input; transparent unless loading, so the
    /// layout never shifts.
    fn render_progress(&self) -> impl IntoElement {
        let loading = matches!(self.session.status(), Status::Loading);
        div().flex_none().h(px(1.0)).w_full().bg(if loading {
            theme::accent().opacity(0.8)
        } else {
            theme::separator()
        })
    }

    fn render_body(&self, cx: &mut Context<Self>) -> AnyElement {
        if self.session.needs_argument() {
            let name = self
                .session
                .locked_command()
                .map_or_else(String::new, |command| command.name.clone());
            return centered(format!("Type an argument for {name}"), theme::muted());
        }
        if let Status::Error(message) = self.session.status()
            && self.session.items().is_empty()
            && !matches!(self.session.view(), Some(View::Detail(_)))
        {
            return div()
                .size_full()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap_2()
                .child(div().text_color(theme::danger()).child(message.clone()))
                .child(
                    div()
                        .text_sm()
                        .text_color(theme::muted())
                        .child("Ctrl+R to retry"),
                )
                .into_any_element();
        }
        let loading = matches!(self.session.status(), Status::Loading);
        match self.session.view() {
            None if loading => centered("Loading…", theme::muted()),
            None => centered("No results", theme::muted()),
            Some(View::Detail(detail)) => self.render_detail_view(detail),
            Some(View::List(list)) if list.items.is_empty() => {
                if loading {
                    centered("Loading…", theme::muted())
                } else {
                    centered(
                        list.empty_text
                            .clone()
                            .unwrap_or_else(|| "No results".to_owned()),
                        theme::muted(),
                    )
                }
            }
            Some(View::List(list)) => {
                let rows = self.render_list(cx);
                if list.show_detail {
                    let detail = self
                        .session
                        .selected_item()
                        .and_then(|item| item.detail.clone())
                        .unwrap_or_default();
                    div()
                        .size_full()
                        .flex()
                        .child(div().w(px(WINDOW_WIDTH * 0.42)).h_full().child(rows))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .h_full()
                                .border_l_1()
                                .border_color(theme::border())
                                .child(self.render_detail(&detail, "detail-pane")),
                        )
                        .into_any_element()
                } else {
                    rows
                }
            }
        }
    }

    fn render_list(&self, cx: &mut Context<Self>) -> AnyElement {
        let count = self.session.items().len();
        let stale = self.session.is_stale();
        uniform_list(
            "results",
            count,
            cx.processor(|view, range: std::ops::Range<usize>, window, cx| {
                let selected = view.session.selected();
                let scale_factor = window.scale_factor();
                range
                    .filter_map(|index| {
                        let item = view.session.items().get(index)?;
                        Some(render_row(item, index, index == selected, scale_factor, cx))
                    })
                    .collect::<Vec<_>>()
            }),
        )
        .track_scroll(self.list_scroll.clone())
        .size_full()
        .py_1()
        .opacity(if stale { 0.55 } else { 1.0 })
        .into_any_element()
    }

    fn render_detail_view(&self, detail: &DetailView) -> AnyElement {
        div()
            .size_full()
            .flex()
            .flex_col()
            .children((!detail.title.is_empty()).then(|| {
                div()
                    .flex_none()
                    .px_4()
                    .pt_3()
                    .text_lg()
                    .child(detail.title.clone())
            }))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .child(self.render_detail(&detail.detail, "detail-view")),
            )
            .into_any_element()
    }

    fn render_detail(&self, detail: &Detail, id: &'static str) -> impl IntoElement {
        div()
            .id(id)
            .size_full()
            .overflow_y_scroll()
            .track_scroll(&self.detail_scroll)
            .p_4()
            .flex()
            .flex_col()
            .gap_3()
            .children(detail.image.clone().map(|path| {
                div()
                    .w_full()
                    .max_h(px(220.0))
                    .p_2()
                    .rounded(px(theme::active().metrics.row_radius))
                    .bg(theme::active().colors.field)
                    .border_1()
                    .border_color(theme::border())
                    .flex()
                    .items_center()
                    .justify_center()
                    .overflow_hidden()
                    .child(
                        img(path)
                            .max_w_full()
                            .max_h(px(200.0))
                            .object_fit(ObjectFit::Contain),
                    )
            }))
            .children((!detail.body.is_empty()).then(|| markdown::render(&detail.body)))
            .children((!detail.metadata.is_empty()).then(|| {
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .pt_2()
                    .border_t_1()
                    .border_color(theme::border())
                    .children(detail.metadata.iter().map(|(key, value)| {
                        div()
                            .flex()
                            .gap_2()
                            .text_xs()
                            .child(
                                div()
                                    .w(px(96.0))
                                    .text_color(theme::muted())
                                    .child(key.clone()),
                            )
                            .child(div().flex_1().min_w_0().truncate().child(value.clone()))
                    }))
            }))
    }

    fn render_footer(&self, cx: &App) -> impl IntoElement {
        if let Some(open) = &self.form {
            let submit = open.page.read(cx).submit_title().to_owned();
            return div()
                .flex_none()
                .h(px(FOOTER_HEIGHT))
                .w_full()
                .px_4()
                .flex()
                .items_center()
                .gap_3()
                .border_t_1()
                .border_color(theme::separator())
                .text_xs()
                .text_color(theme::muted())
                .child(
                    div()
                        .flex_1()
                        .truncate()
                        .text_color(theme::tertiary())
                        .child("Stays open while switching windows"),
                )
                .child(hint(&submit, &["↵"]))
                .child(hint("Next Field", &["Tab"]))
                .child(hint("Back", &["Esc"]));
        }
        let command = self.session.command();
        let name = command.map_or_else(String::new, |command| command.name.clone());
        let status: Option<(String, Hsla)> = match self.session.status() {
            Status::Error(message) if !self.session.items().is_empty() => {
                Some((message.clone(), theme::danger()))
            }
            Status::Loading if self.session.is_stale() => {
                Some(("Updating…".to_owned(), theme::muted()))
            }
            Status::Loading if self.session.view().is_some() => {
                Some(("Loading more…".to_owned(), theme::muted()))
            }
            _ => None,
        };
        let compact = self.is_compact();
        let primary = if compact {
            None
        } else {
            self.session
                .actions()
                .first()
                .map(|action| action.title.clone())
        };
        let has_actions = !compact && !self.session.actions().is_empty();
        div()
            .flex_none()
            .h(px(FOOTER_HEIGHT))
            .w_full()
            .px_4()
            .flex()
            .items_center()
            .gap_3()
            .border_t_1()
            .border_color(theme::separator())
            .text_xs()
            .text_color(theme::muted())
            .child(div().flex_none().text_color(theme::muted()).child(name))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .children(status.map(|(text, color)| div().text_color(color).child(text)))
                    .when(status_is_none(self), |div| {
                        div.text_color(theme::tertiary())
                            .child(self.backend.clone())
                    }),
            )
            .children(primary.map(|title| hint(&title, &["↵"])))
            .when(has_actions, |footer| {
                footer
                    .child(div().w(px(1.0)).h(px(14.0)).bg(theme::separator()))
                    .child(hint("Actions", &["Ctrl", "K"]))
            })
            .when(!has_actions, |footer| {
                footer.child(hint("Shortcuts", &["Ctrl", "/"]))
            })
    }

    fn render_actions(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let cursor = self.session.action_cursor()?;
        let actions: Vec<Action> = self.session.actions().to_vec();
        Some(
            div()
                .absolute()
                .right(px(12.0))
                .bottom(px(FOOTER_HEIGHT + 6.0))
                .w(px(300.0))
                .p_1p5()
                .rounded(px(theme::active().metrics.row_radius + 2.0))
                .border_1()
                .border_color(theme::border())
                .bg(theme::overlay())
                .shadow_lg()
                .flex()
                .flex_col()
                .children(actions.into_iter().enumerate().map(|(index, action)| {
                    div()
                        .id(("action", index))
                        .h(px(32.0))
                        .px_2p5()
                        .flex()
                        .items_center()
                        .rounded(px(theme::active().metrics.row_radius - 2.0))
                        .text_sm()
                        .hover(|row| row.bg(theme::hover()))
                        .when(index == cursor, |row| row.bg(theme::selection()))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .child(action.title.clone()),
                        )
                        .when(index == 0, |row| row.child(keycap("↵")))
                        .on_click(cx.listener(move |view, _, _window, cx| {
                            let effect = view.session.run(&action);
                            view.perform(effect, cx);
                        }))
                }))
                .into_any_element(),
        )
    }
}

/// A key drawn as a small cap, Raycast-style.
fn keycap(label: &str) -> impl IntoElement + use<> {
    let colors = &theme::active().colors;
    div()
        .flex_none()
        .min_w(px(18.0))
        .h(px(18.0))
        .px_1()
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(4.0))
        .bg(colors.keycap)
        .text_color(colors.keycap_text)
        .text_xs()
        .child(label.to_owned())
}

/// `Title [key] [key]` in the footer.
fn hint(title: &str, keys: &[&str]) -> impl IntoElement + use<> {
    div()
        .flex_none()
        .flex()
        .items_center()
        .gap_1()
        .child(
            div()
                .pr_1()
                .text_color(theme::muted())
                .child(title.to_owned()),
        )
        .children(keys.iter().map(|key| keycap(key)))
}

fn status_is_none(view: &LauncherView) -> bool {
    match view.session.status() {
        Status::Error(_) => view.session.items().is_empty(),
        Status::Loading => view.session.view().is_none(),
        Status::Ready => true,
    }
}

fn centered(text: impl Into<SharedString>, color: Hsla) -> AnyElement {
    div()
        .size_full()
        .flex()
        .items_center()
        .justify_center()
        .text_color(color)
        .child(text.into())
        .into_any_element()
}

const ICON_SIZE: f32 = 26.0;

fn render_icon(icon: Option<&Icon>, scale_factor: f32) -> AnyElement {
    let frame = div()
        .flex_none()
        .size(px(ICON_SIZE))
        .rounded(px(6.0))
        .flex()
        .items_center()
        .justify_center()
        .overflow_hidden();
    match icon {
        Some(Icon::File(path)) => {
            let source = icons::load(path, ICON_SIZE, scale_factor)
                .map_or_else(|| ImageSource::from(path.clone()), ImageSource::Render);
            frame
                .child(
                    img(source)
                        .size(px(ICON_SIZE))
                        .object_fit(ObjectFit::Contain),
                )
                .into_any_element()
        }
        Some(Icon::Glyph(glyph)) => frame
            .bg(glyph_tint(glyph))
            .text_color(gpui::white())
            .text_xs()
            .child(glyph.clone())
            .into_any_element(),
        None => frame.into_any_element(),
    }
}

/// Stable per-glyph tint so rows are easy to tell apart.
fn glyph_tint(glyph: &str) -> Hsla {
    let hash = glyph
        .chars()
        .fold(0_u32, |acc, c| acc.wrapping_mul(31).wrapping_add(c as u32));
    #[allow(
        clippy::cast_precision_loss,
        reason = "hue only needs coarse precision"
    )]
    let hue = (hash % 360) as f32 / 360.0;
    hsla(hue, 0.50, theme::active().metrics.glyph_lightness, 1.0)
}

fn render_row(
    item: &ListItem,
    index: usize,
    selected: bool,
    scale_factor: f32,
    cx: &mut Context<LauncherView>,
) -> AnyElement {
    // The outer element spans the list width so the highlight fills the row;
    // uniform_list does not stretch its children.
    let content = div()
        .size_full()
        .px_2()
        .flex()
        .items_center()
        .gap_3()
        .rounded(px(theme::active().metrics.row_radius))
        .when(!selected, |row| row.hover(|row| row.bg(theme::hover())))
        .when(selected, |row| row.bg(theme::selection()))
        .child(render_icon(item.icon.as_ref(), scale_factor))
        // Title and subtitle share a line, the subtitle dimmer.
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .items_baseline()
                .gap_2()
                .child(
                    div()
                        .flex_none()
                        .max_w(px(360.0))
                        .truncate()
                        .text_sm()
                        .child(item.title.clone()),
                )
                .children(item.subtitle.clone().map(|subtitle| {
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_sm()
                        .text_color(theme::tertiary())
                        .child(subtitle)
                })),
        )
        .children(item.accessories.iter().map(|accessory| {
            div()
                .flex_none()
                .text_xs()
                .text_color(theme::tertiary())
                .child(accessory.clone())
        }));
    div()
        .id(index)
        .w_full()
        .h(px(ROW_HEIGHT))
        .px_2()
        .child(content)
        .on_click(
            cx.listener(move |view, event: &gpui::ClickEvent, _window, cx| {
                view.session.select(index);
                if event.click_count() >= 2 {
                    let effect = view.session.confirm();
                    view.perform(effect, cx);
                } else {
                    cx.notify();
                }
            }),
        )
        .into_any_element()
}

impl Focusable for LauncherView {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.input.read(cx).focus_handle(cx)
    }
}

impl Render for LauncherView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if std::mem::take(&mut self.refocus) {
            match &self.form {
                Some(open) => open.page.read(cx).focus(window, cx),
                None => self.input.read(cx).focus(window),
            }
        }
        if !self.painted {
            self.painted = true;
            debug!(
                elapsed_us = self.opened.elapsed().as_micros(),
                "first frame built"
            );
        }
        // The panel fills the surface: the compositor blurs the whole window, so
        // a transparent margin would show as a square blurred band.
        let compact = self.is_compact();
        let body = if compact {
            None
        } else {
            Some(match &self.form {
                Some(open) => open.page.clone().into_any_element(),
                None => self.render_body(cx),
            })
        };
        let actions = if self.form.is_some() || compact {
            None
        } else {
            self.render_actions(cx)
        };
        let theme = theme::active();
        window.set_rem_size(px(theme.metrics.font_size));
        div()
            .key_context("AskoalaLauncher")
            .when_some(theme.metrics.font_family.clone(), |root, family| {
                root.font_family(family)
            })
            .on_action(cx.listener(Self::dismiss))
            .on_action(cx.listener(Self::select_next))
            .on_action(cx.listener(Self::select_previous))
            .on_action(cx.listener(Self::page_down))
            .on_action(cx.listener(Self::page_up))
            .on_action(cx.listener(Self::confirm))
            .on_action(cx.listener(Self::toggle_actions))
            .on_action(cx.listener(Self::enter_command))
            .on_action(cx.listener(Self::refresh))
            .on_action(cx.listener(Self::show_shortcuts))
            .when(compact, |root| {
                root.on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|_, _, _, cx| cx.emit(LauncherEvent::Dismissed)),
                )
            })
            .size_full()
            .pl(px(SHADOW_MARGIN_X))
            .pr(px(SHADOW_MARGIN_X))
            .pt(px(SHADOW_MARGIN_TOP))
            .pb(px(SHADOW_MARGIN_BOTTOM))
            .text_color(theme::text())
            .child(
                div()
                    .relative()
                    .flex()
                    .flex_col()
                    .w_full()
                    .when(!compact, gpui::Styled::h_full)
                    .overflow_hidden()
                    .rounded(px(theme.metrics.radius))
                    .border_1()
                    .border_color(theme::border())
                    .bg(theme.panel())
                    .shadow(panel_shadows(&theme))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(self.render_header(cx))
                    .when_some(body, |panel, body| {
                        panel
                            .child(self.render_progress())
                            .child(div().flex_1().min_h_0().child(body))
                    })
                    .child(self.render_footer(cx))
                    .children(actions),
            )
    }
}

shortcuts::keymap!(LAUNCHER_SHORTCUTS, launcher_bindings, "AskoalaLauncher", {
    "Launcher" => "Run the primary action": Confirm => ["enter"];
    "Launcher" => "Open the action panel": ToggleActions => ["ctrl-k"];
    "Launcher" => "Enter the selected command": EnterCommand => ["tab"];
    "Launcher" => "Back: close panel, leave command, hide": Dismiss => ["escape"];
    "Launcher" => "Refresh the current command": Refresh => ["ctrl-r"];
    "Launcher" => "Show keyboard shortcuts": ShowShortcuts => ["ctrl-/"];
    "Navigation" => "Next item": SelectNext => ["down", "ctrl-n"];
    "Navigation" => "Previous item": SelectPrevious => ["up", "ctrl-p"];
    "Navigation" => "Next page": PageDown => ["pagedown"];
    "Navigation" => "Previous page": PageUp => ["pageup"];
});

/// Shown in the shortcut list only; Backspace itself is a text binding.
pub(crate) static LEAVE_COMMAND: shortcuts::Shortcut = shortcuts::Shortcut {
    group: "Launcher",
    title: "Leave the command (empty input)",
    keys: &["backspace"],
};

/// Registers UI key bindings; call once before opening the launcher window.
pub fn init(cx: &mut App) {
    text_input::bind_keys(cx);
    form::bind_keys(cx);
    cx.bind_keys(launcher_bindings());
}

/// Opens a new launcher window with `request` applied and the input focused.
///
/// The daemon opens one window per show and destroys it on hide.
///
fn panel_shadows(theme: &theme::Theme) -> Vec<BoxShadow> {
    if theme.dark {
        vec![
            BoxShadow {
                color: hsla(0.0, 0.0, 0.0, 0.42),
                offset: point(px(0.0), px(2.0)),
                blur_radius: px(5.0),
                spread_radius: px(-1.0),
            },
            BoxShadow {
                color: hsla(0.0, 0.0, 0.0, 0.24),
                offset: point(px(0.0), px(1.0)),
                blur_radius: px(2.0),
                spread_radius: px(0.0),
            },
        ]
    } else {
        vec![
            BoxShadow {
                color: hsla(0.0, 0.0, 0.0, 0.14),
                offset: point(px(0.0), px(2.0)),
                blur_radius: px(5.0),
                spread_radius: px(-1.0),
            },
            BoxShadow {
                color: hsla(0.0, 0.0, 0.0, 0.08),
                offset: point(px(0.0), px(1.0)),
                blur_radius: px(2.0),
                spread_radius: px(0.0),
            },
        ]
    }
}

/// # Errors
///
/// Returns an error when GPUI cannot create the native window.
pub fn open_launcher_window(
    cx: &mut App,
    options: LauncherOptions,
    query: SharedString,
    request: &CommandRequest,
) -> anyhow::Result<WindowHandle<LauncherView>> {
    let bounds = Bounds::centered(
        None,
        size(
            px(WINDOW_WIDTH + SHADOW_MARGIN_X * 2.0),
            px(WINDOW_HEIGHT + SHADOW_MARGIN_TOP + SHADOW_MARGIN_BOTTOM),
        ),
        cx,
    );
    let request = request.clone();
    cx.open_window(
        WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            titlebar: None,
            window_background: WindowBackgroundAppearance::Transparent,
            focus: true,
            show: true,
            kind: WindowKind::Normal,
            is_movable: false,
            app_id: Some(APP_ID.to_owned()),
            window_decorations: Some(WindowDecorations::Client),
            ..Default::default()
        },
        move |window, cx| {
            let view = cx.new(|cx| {
                let mut view = LauncherView::new(&options, window, cx);
                view.start(&query, &request, cx);
                view
            });
            view.read(cx).focus(window, cx);
            view
        },
    )
}
