//! Declarative forms (`docs/design.md` section 6.4), shared by built-in
//! commands and external plugins: the provider describes fields, the host
//! renders, focuses and checks required fields, and `submit` validates.

use std::collections::BTreeMap;

use askoala_core::view::{FieldKind, FieldValue, Form, FormValues};
use gpui::{
    AnyElement, App, Context, Entity, EventEmitter, FocusHandle, Focusable, Hsla, IntoElement,
    MouseButton, Render, ScrollHandle, SharedString, Subscription, Window, actions, div,
    prelude::*, px,
};

use crate::{
    shortcuts,
    text_input::{InputChanged, TextInput},
    theme,
};

actions!(
    askoala_form,
    [
        NextField,
        PreviousField,
        SubmitForm,
        CancelForm,
        ToggleChoice,
        NextChoice,
        PreviousChoice,
    ]
);

shortcuts::keymap!(FORM_SHORTCUTS, form_bindings, "AskoalaForm", {
    "Forms" => "Next field": NextField => ["tab"];
    "Forms" => "Previous field": PreviousField => ["shift-tab"];
    "Forms" => "Submit the form": SubmitForm => ["enter", "ctrl-enter"];
    "Forms" => "Back without saving": CancelForm => ["escape"];
});

shortcuts::keymap!(CHOICE_SHORTCUTS, choice_bindings, "AskoalaFormChoice", {
    "Forms" => "Toggle a checkbox": ToggleChoice => ["space"];
    "Forms" => "Next option": NextChoice => ["right", "down"];
    "Forms" => "Previous option": PreviousChoice => ["left", "up"];
});

pub fn bind_keys(cx: &mut App) {
    cx.bind_keys(form_bindings());
    cx.bind_keys(choice_bindings());
}

/// What the launcher does with a form.
#[derive(Clone, Debug)]
pub enum FormEvent {
    Submit { form_id: String, values: FormValues },
    Cancel,
}

enum FieldState {
    Text(Entity<TextInput>),
    Checkbox(bool),
    Select(usize),
}

pub struct FormPage {
    form: Form,
    fields: Vec<FieldState>,
    /// Focus targets for checkboxes and selects; text fields use their input.
    handles: Vec<FocusHandle>,
    /// Focus target of the form itself, for forms without fields.
    anchor: FocusHandle,
    errors: BTreeMap<String, String>,
    notice: Option<String>,
    submitting: bool,
    submitting_secondary: bool,
    scroll: ScrollHandle,
    /// Width of the page; the launcher window has a fixed size.
    width: f32,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<FormEvent> for FormPage {}

const LABEL_WIDTH: f32 = 140.0;
/// Horizontal padding of the form page.
const PADDING_X: f32 = 24.0;
const CONTROL_HEIGHT: f32 = 34.0;

impl FormPage {
    pub fn new(form: Form, width: f32, cx: &mut Context<Self>) -> Self {
        let mut subscriptions = Vec::new();
        let fields = form
            .fields
            .iter()
            .map(|field| match &field.kind {
                FieldKind::Text { value, placeholder } => {
                    let value = value.clone();
                    let placeholder = placeholder.clone();
                    let input = cx.new(|cx| {
                        let mut input = TextInput::new(placeholder, cx).compact();
                        input.set_text(value, cx);
                        input
                    });
                    let id = field.id.clone();
                    // Editing a field clears its error.
                    subscriptions.push(cx.subscribe(
                        &input,
                        move |page, _, _: &InputChanged, cx| {
                            if page.errors.remove(&id).is_some() || page.notice.take().is_some() {
                                cx.notify();
                            }
                        },
                    ));
                    FieldState::Text(input)
                }
                FieldKind::Password { placeholder } => {
                    let placeholder = placeholder.clone();
                    let input = cx.new(|cx| TextInput::new(placeholder, cx).compact().masked());
                    let id = field.id.clone();
                    subscriptions.push(cx.subscribe(
                        &input,
                        move |page, _, _: &InputChanged, cx| {
                            if page.errors.remove(&id).is_some() || page.notice.take().is_some() {
                                cx.notify();
                            }
                        },
                    ));
                    FieldState::Text(input)
                }
                FieldKind::Checkbox { value } => FieldState::Checkbox(*value),
                FieldKind::Select { options, value } => FieldState::Select(
                    options
                        .iter()
                        .position(|option| option.value == *value)
                        .unwrap_or(0),
                ),
            })
            .collect();
        let handles = form.fields.iter().map(|_| cx.focus_handle()).collect();
        Self {
            form,
            fields,
            handles,
            anchor: cx.focus_handle(),
            errors: BTreeMap::new(),
            notice: None,
            submitting: false,
            submitting_secondary: false,
            scroll: ScrollHandle::new(),
            width,
            _subscriptions: subscriptions,
        }
    }

    #[must_use]
    pub fn title(&self) -> &str {
        &self.form.title
    }

    #[must_use]
    pub fn submit_title(&self) -> &str {
        if self.form.submit_title.is_empty() {
            "Submit"
        } else {
            &self.form.submit_title
        }
    }

    fn field_handle(&self, index: usize, cx: &App) -> FocusHandle {
        match &self.fields[index] {
            FieldState::Text(input) => input.read(cx).focus_handle_ref().clone(),
            _ => self.handles[index].clone(),
        }
    }

    fn focused_index(&self, window: &Window, cx: &App) -> Option<usize> {
        (0..self.fields.len()).find(|&index| self.field_handle(index, cx).is_focused(window))
    }

    /// Focuses the first field with an error, else the first field.
    pub fn focus(&self, window: &mut Window, cx: &App) {
        let index = self
            .form
            .fields
            .iter()
            .position(|field| self.errors.contains_key(&field.id))
            .unwrap_or(0);
        if index < self.fields.len() {
            self.field_handle(index, cx).focus(window);
        } else {
            self.anchor.focus(window);
        }
    }

    /// Keeps the currently focused form control intact, falling back to
    /// [`Self::focus`] when no control has focus.
    pub fn focus_if_unfocused(&self, window: &mut Window, cx: &App) {
        if self.focused_index(window, cx).is_none() {
            self.focus(window, cx);
        }
    }

    /// Shows the provider's errors or inline notice; focus updates on the
    /// launcher's next frame when there are errors.
    pub fn show_feedback(
        &mut self,
        errors: BTreeMap<String, String>,
        notice: Option<String>,
        cx: &mut Context<Self>,
    ) {
        self.submitting = false;
        self.submitting_secondary = false;
        self.errors = errors;
        self.notice = notice;
        cx.notify();
    }

    /// Shows the provider's verdict; an empty map means the form is done.
    pub fn set_errors(
        &mut self,
        errors: BTreeMap<String, String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.submitting = false;
        self.errors = errors;
        self.focus(window, cx);
        cx.notify();
    }

    fn values(&self, cx: &App) -> FormValues {
        self.form
            .fields
            .iter()
            .zip(&self.fields)
            .map(|(field, state)| {
                let value = match (state, &field.kind) {
                    // A single space clears a saved secret, so passwords
                    // are passed on untrimmed.
                    (FieldState::Text(input), FieldKind::Password { .. }) => {
                        FieldValue::Text(input.read(cx).text().to_string())
                    }
                    (FieldState::Text(input), _) => {
                        FieldValue::Text(input.read(cx).text().trim().to_owned())
                    }
                    (FieldState::Checkbox(checked), _) => FieldValue::Bool(*checked),
                    (FieldState::Select(index), FieldKind::Select { options, .. }) => {
                        FieldValue::Text(
                            options
                                .get(*index)
                                .map(|option| option.value.clone())
                                .unwrap_or_default(),
                        )
                    }
                    (FieldState::Select(_), _) => FieldValue::Text(String::new()),
                };
                (field.id.clone(), value)
            })
            .collect()
    }

    fn submit(&mut self, secondary: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.submitting {
            return;
        }
        let form_id = if secondary {
            let Some(id) = self.form.secondary_id.clone() else {
                return;
            };
            id
        } else {
            self.form.id.clone()
        };
        let values = self.values(cx);
        let missing: BTreeMap<String, String> = self
            .form
            .fields
            .iter()
            .filter(|field| field.required)
            .filter(|field| {
                values
                    .get(&field.id)
                    .is_none_or(|value| value.as_text().is_empty())
            })
            .filter(|field| !matches!(field.kind, FieldKind::Checkbox { .. }))
            .map(|field| (field.id.clone(), format!("{} is required", field.label)))
            .collect();
        if !missing.is_empty() {
            self.notice = None;
            self.set_errors(missing, window, cx);
            return;
        }
        self.submitting = true;
        self.submitting_secondary = secondary;
        self.errors.clear();
        self.notice = None;
        cx.emit(FormEvent::Submit { form_id, values });
        cx.notify();
    }

    fn move_focus(&mut self, delta: isize, window: &mut Window, cx: &mut Context<Self>) {
        let count = self.fields.len();
        if count == 0 {
            return;
        }
        let current = self.focused_index(window, cx).unwrap_or(0);
        let next = (current.cast_signed() + delta).rem_euclid(count.cast_signed());
        self.field_handle(next.cast_unsigned(), cx).focus(window);
        cx.notify();
    }

    fn next_field(&mut self, _: &NextField, window: &mut Window, cx: &mut Context<Self>) {
        self.move_focus(1, window, cx);
    }

    fn previous_field(&mut self, _: &PreviousField, window: &mut Window, cx: &mut Context<Self>) {
        self.move_focus(-1, window, cx);
    }

    fn submit_form(&mut self, _: &SubmitForm, window: &mut Window, cx: &mut Context<Self>) {
        self.submit(false, window, cx);
    }

    #[allow(clippy::unused_self, reason = "GPUI action handlers take self")]
    fn cancel_form(&mut self, _: &CancelForm, _: &mut Window, cx: &mut Context<Self>) {
        cx.emit(FormEvent::Cancel);
    }

    fn change_choice(&mut self, index: usize, delta: isize, cx: &mut Context<Self>) {
        let options = match &self.form.fields[index].kind {
            FieldKind::Select { options, .. } => options.len(),
            _ => 0,
        };
        match &mut self.fields[index] {
            FieldState::Checkbox(checked) => *checked = !*checked,
            FieldState::Select(selected) if options > 0 => {
                *selected = (selected.cast_signed() + delta)
                    .rem_euclid(options.cast_signed())
                    .cast_unsigned();
            }
            _ => return,
        }
        self.errors.remove(&self.form.fields[index].id);
        cx.notify();
    }

    fn toggle_choice(&mut self, _: &ToggleChoice, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(index) = self.focused_index(window, cx) {
            self.change_choice(index, 1, cx);
        }
    }

    fn next_choice(&mut self, _: &NextChoice, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(index) = self.focused_index(window, cx) {
            self.change_choice(index, 1, cx);
        }
    }

    fn previous_choice(&mut self, _: &PreviousChoice, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(index) = self.focused_index(window, cx) {
            self.change_choice(index, -1, cx);
        }
    }

    fn render_control(&self, index: usize, focused: bool, cx: &mut Context<Self>) -> AnyElement {
        let border = if focused {
            theme::accent()
        } else if self.errors.contains_key(&self.form.fields[index].id) {
            theme::danger()
        } else {
            theme::border()
        };
        let frame = |content: AnyElement| {
            div()
                .h(px(CONTROL_HEIGHT))
                .w_full()
                .px_3()
                .flex()
                .items_center()
                .rounded(px(theme::active().metrics.row_radius - 2.0))
                .border_1()
                .border_color(border)
                .bg(theme::field())
                .child(content)
        };
        match &self.fields[index] {
            FieldState::Text(input) => frame(input.clone().into_any_element()).into_any_element(),
            FieldState::Checkbox(checked) => {
                let checked = *checked;
                div()
                    .id(("form-check", index))
                    .key_context("AskoalaFormChoice")
                    .track_focus(&self.handles[index])
                    .h(px(CONTROL_HEIGHT))
                    .flex()
                    .items_center()
                    .gap_2()
                    .cursor_pointer()
                    .child(
                        div()
                            .size(px(18.0))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded_sm()
                            .border_1()
                            .border_color(border)
                            .when(checked, |box_| {
                                box_.bg(theme::accent()).text_color(theme::on_accent())
                            })
                            .text_xs()
                            .child(if checked { "✓" } else { "" }),
                    )
                    .child(
                        div()
                            .text_sm()
                            .text_color(theme::muted())
                            .child(if checked { "On" } else { "Off" }),
                    )
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |page, _, window, cx| {
                            page.handles[index].focus(window);
                            page.change_choice(index, 1, cx);
                        }),
                    )
                    .into_any_element()
            }
            FieldState::Select(selected) => {
                let title = match &self.form.fields[index].kind {
                    FieldKind::Select { options, .. } => options
                        .get(*selected)
                        .map(|option| option.title.clone())
                        .unwrap_or_default(),
                    _ => String::new(),
                };
                div()
                    .id(("form-select", index))
                    .key_context("AskoalaFormChoice")
                    .track_focus(&self.handles[index])
                    .w_full()
                    .cursor_pointer()
                    .child(frame(
                        div()
                            .w_full()
                            .flex()
                            .justify_between()
                            .text_sm()
                            .child(div().text_color(theme::muted()).child("‹"))
                            .child(div().truncate().child(title))
                            .child(div().text_color(theme::muted()).child("›"))
                            .into_any_element(),
                    ))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |page, _, window, cx| {
                            page.handles[index].focus(window);
                            page.change_choice(index, 1, cx);
                        }),
                    )
                    .into_any_element()
            }
        }
    }

    /// Fixed widths instead of flex growth: see [`Render::render`].
    fn control_width(&self) -> f32 {
        self.width - 2.0 * PADDING_X - LABEL_WIDTH - 16.0
    }

    fn render_secondary_button(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let title = self.form.secondary_title.as_deref()?;
        self.form.secondary_id.as_deref()?;
        let label: SharedString = if self.submitting && self.submitting_secondary {
            "Testing…".into()
        } else {
            title.to_owned().into()
        };
        Some(
            div()
                .id("form-secondary")
                .flex_none()
                .h(px(CONTROL_HEIGHT))
                .px_4()
                .flex()
                .items_center()
                .rounded(px(theme::active().metrics.row_radius - 2.0))
                .bg(theme::field())
                .border_1()
                .border_color(theme::border())
                .text_color(if self.submitting {
                    theme::muted()
                } else {
                    theme::text()
                })
                .text_sm()
                .cursor_pointer()
                .child(label)
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|page, _, window, cx| page.submit(true, window, cx)),
                )
                .into_any_element(),
        )
    }

    fn render_button(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let color: Hsla = if self.form.destructive {
            theme::danger()
        } else {
            theme::accent()
        };
        let label: SharedString = if self.submitting && !self.submitting_secondary {
            "Working…".into()
        } else {
            format!("{}  ↵", self.submit_title()).into()
        };
        div()
            .id("form-submit")
            .flex_none()
            .h(px(CONTROL_HEIGHT))
            .px_4()
            .flex()
            .items_center()
            .rounded(px(theme::active().metrics.row_radius - 2.0))
            .bg(color.opacity(if self.submitting { 0.4 } else { 0.85 }))
            .text_color(theme::on_accent())
            .text_sm()
            .cursor_pointer()
            .child(label)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|page, _, window, cx| page.submit(false, window, cx)),
            )
    }
}

impl Focusable for FormPage {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        if self.fields.is_empty() {
            self.anchor.clone()
        } else {
            self.field_handle(0, cx)
        }
    }
}

impl Render for FormPage {
    #[allow(clippy::too_many_lines, reason = "one declarative layout")]
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let focused = self.focused_index(window, cx);
        let form_error = self.errors.get("").cloned();
        let form_notice = self.notice.clone();
        let success_color = theme::active().colors.success;
        let rows: Vec<AnyElement> = (0..self.fields.len())
            .map(|index| {
                let field = &self.form.fields[index];
                let label = if field.required {
                    format!("{} *", field.label)
                } else {
                    field.label.clone()
                };
                let error = self.errors.get(&field.id).cloned();
                let info = field.info.clone();
                let is_focused = focused == Some(index);
                div()
                    .w_full()
                    .flex()
                    .items_start()
                    .gap_4()
                    .child(
                        div()
                            .flex_none()
                            .w(px(LABEL_WIDTH))
                            .h(px(CONTROL_HEIGHT))
                            .flex()
                            .items_center()
                            .justify_end()
                            .text_sm()
                            .text_color(if is_focused {
                                theme::text()
                            } else {
                                theme::muted()
                            })
                            .child(label),
                    )
                    .child(
                        div()
                            .w(px(self.control_width()))
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(self.render_control(index, is_focused, cx))
                            .children(error.map(|error| {
                                div().text_xs().text_color(theme::danger()).child(error)
                            }))
                            .children(info.map(|info| {
                                div().text_xs().text_color(theme::muted()).child(info)
                            })),
                    )
                    .into_any_element()
            })
            .collect();
        // A form without fields still needs a focus target for its keys.
        div()
            .id("form")
            .key_context("AskoalaForm")
            .on_action(cx.listener(Self::next_field))
            .on_action(cx.listener(Self::previous_field))
            .on_action(cx.listener(Self::submit_form))
            .on_action(cx.listener(Self::cancel_form))
            .on_action(cx.listener(Self::toggle_choice))
            .on_action(cx.listener(Self::next_choice))
            .on_action(cx.listener(Self::previous_choice))
            .size_full()
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            .px(px(PADDING_X))
            .py_5()
            .track_focus(&self.anchor)
            .child(
                // A scroll container gives its children an indefinite width,
                // so percentages inside would collapse to content size.
                div()
                    .w(px(self.width - 2.0 * PADDING_X))
                    .flex()
                    .flex_col()
                    .gap_3()
                    .children(self.form.description.clone().map(|description| {
                        div()
                            .text_sm()
                            .text_color(theme::muted())
                            .pb_1()
                            .child(description)
                    }))
                    .children(rows)
                    .children(form_notice.map(|notice| {
                        div()
                            .px_3()
                            .py_2()
                            .rounded_md()
                            .bg(success_color.opacity(0.15))
                            .text_sm()
                            .text_color(success_color)
                            .child(notice)
                    }))
                    .children(form_error.map(|error| {
                        div()
                            .px_3()
                            .py_2()
                            .rounded_md()
                            .bg(theme::danger().opacity(0.15))
                            .text_sm()
                            .text_color(theme::danger())
                            .child(error)
                    }))
                    .child(
                        div()
                            .w_full()
                            .pt_2()
                            .flex()
                            .justify_end()
                            .gap_2()
                            .children(self.render_secondary_button(cx))
                            .child(self.render_button(cx)),
                    ),
            )
    }
}
