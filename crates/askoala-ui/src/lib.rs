mod text_input;

use askoala_core::CommandRequest;
use gpui::{
    App, Bounds, Context, Entity, EventEmitter, FocusHandle, Focusable, KeyBinding, Render,
    SharedString, Subscription, Window, WindowBackgroundAppearance, WindowBounds,
    WindowDecorations, WindowHandle, WindowKind, WindowOptions, actions, div, hsla, prelude::*, px,
    size,
};

use text_input::TextInput;

pub const APP_ID: &str = "com.lonestack.askoala";
const WINDOW_WIDTH: f32 = 720.0;
const WINDOW_HEIGHT: f32 = 360.0;
/// Panel opacity over a compositor blur; low enough for the blur to show.
const BLURRED_PANEL_ALPHA: f32 = 0.55;
/// Panel opacity without blur; high enough to keep text readable over any
/// background.
const TRANSLUCENT_PANEL_ALPHA: f32 = 0.88;

actions!(askoala_launcher, [Dismiss]);

/// Emitted when the user dismisses the window; the daemon then destroys it.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LauncherEvent {
    /// Escape was pressed.
    Dismissed,
    /// Another window took focus and `hide_on_focus_loss` is enabled.
    FocusLost,
}

pub struct LauncherView {
    input: Entity<TextInput>,
    plugin: SharedString,
    backend: SharedString,
    panel_alpha: f32,
    was_active: bool,
    _activation: Option<Subscription>,
}

impl EventEmitter<LauncherEvent> for LauncherView {}

impl LauncherView {
    #[must_use]
    pub fn new(options: &LauncherOptions, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let activation = options.hide_on_focus_loss.then(|| {
            cx.observe_window_activation(window, |view, window, cx| {
                // Only a window that was focused can lose focus; this ignores
                // the inactive state before the compositor first activates it.
                if window.is_window_active() {
                    view.was_active = true;
                } else if view.was_active {
                    view.was_active = false;
                    cx.emit(LauncherEvent::FocusLost);
                }
            })
        });
        Self {
            input: cx.new(|cx| TextInput::new("Search applications and commands", cx)),
            plugin: "launch".into(),
            backend: options.backend.clone(),
            panel_alpha: if options.blurred {
                BLURRED_PANEL_ALPHA
            } else {
                TRANSLUCENT_PANEL_ALPHA
            },
            was_active: false,
            _activation: activation,
        }
    }

    /// Current query text, kept by the daemon across window instances.
    #[must_use]
    pub fn query(&self, cx: &App) -> SharedString {
        self.input.read(cx).text()
    }

    #[allow(clippy::unused_self, reason = "GPUI action listeners take &mut self")]
    fn dismiss(&mut self, _: &Dismiss, _window: &mut Window, cx: &mut Context<Self>) {
        cx.emit(LauncherEvent::Dismissed);
    }

    pub fn apply_request(&mut self, request: &CommandRequest, cx: &mut Context<Self>) {
        if let Some(plugin) = &request.plugin {
            self.plugin = plugin.clone().into();
        }
        if let Some(query) = &request.query {
            let query = query.clone();
            self.input.update(cx, |input, cx| input.set_text(query, cx));
        }
        cx.notify();
    }

    pub fn focus(&self, window: &mut Window, cx: &App) {
        self.input.read(cx).focus(window);
    }
}

impl Focusable for LauncherView {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.input.read(cx).focus_handle(cx)
    }
}

impl Render for LauncherView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // The panel fills the surface: the compositor blurs the whole window, so
        // a transparent margin would show as a square blurred band.
        div()
            .key_context("AskoalaLauncher")
            .on_action(cx.listener(Self::dismiss))
            .size_full()
            .text_color(hsla(0.0, 0.0, 0.95, 1.0))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .size_full()
                    .overflow_hidden()
                    .rounded_md()
                    .border_1()
                    .border_color(hsla(0.0, 0.0, 1.0, 0.16))
                    .bg(hsla(0.58, 0.08, 0.10, self.panel_alpha))
                    .child(
                        div()
                            .h(px(64.0))
                            .w_full()
                            .px_4()
                            .flex()
                            .items_center()
                            .border_b_1()
                            .border_color(hsla(0.0, 0.0, 1.0, 0.12))
                            .child(self.input.clone()),
                    )
                    .child(
                        div()
                            .flex_1()
                            .p_4()
                            .flex()
                            .flex_col()
                            .justify_between()
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap_2()
                                    .child(div().text_sm().child(self.plugin.clone()))
                                    .child(
                                        div()
                                            .text_color(hsla(0.38, 0.60, 0.66, 1.0))
                                            .child("Askoala"),
                                    ),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(hsla(0.0, 0.0, 0.64, 1.0))
                                    .child(self.backend.clone()),
                            ),
                    ),
            )
    }
}

/// Registers UI key bindings; call once before opening the launcher window.
pub fn init(cx: &mut App) {
    text_input::bind_keys(cx);
    cx.bind_keys([KeyBinding::new("escape", Dismiss, Some("AskoalaLauncher"))]);
}

/// Per-window settings chosen by the daemon.
#[derive(Clone, Debug)]
pub struct LauncherOptions {
    /// Diagnostic label shown in the footer.
    pub backend: SharedString,
    /// The compositor blurs behind the window.
    pub blurred: bool,
    pub hide_on_focus_loss: bool,
}

/// Opens a new launcher window with `request` applied and the input focused.
///
/// The daemon opens one window per show and destroys it on hide.
///
/// # Errors
///
/// Returns an error when GPUI cannot create the native window.
pub fn open_launcher_window(
    cx: &mut App,
    options: LauncherOptions,
    query: SharedString,
    request: &CommandRequest,
) -> anyhow::Result<WindowHandle<LauncherView>> {
    let bounds = Bounds::centered(None, size(px(WINDOW_WIDTH), px(WINDOW_HEIGHT)), cx);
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
                view.input.update(cx, |input, cx| input.set_text(query, cx));
                view.apply_request(&request, cx);
                view
            });
            view.read(cx).focus(window, cx);
            view
        },
    )
}
