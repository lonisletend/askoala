use askoala_core::CommandRequest;
use gpui::{
    App, Bounds, Context, FocusHandle, Focusable, Render, SharedString, Window,
    WindowBackgroundAppearance, WindowBounds, WindowDecorations, WindowHandle, WindowKind,
    WindowOptions, div, hsla, prelude::*, px, size,
};

pub const APP_ID: &str = "io.askoala.Askoala";
const WINDOW_WIDTH: f32 = 720.0;
const WINDOW_HEIGHT: f32 = 360.0;

pub struct LauncherView {
    focus_handle: FocusHandle,
    plugin: SharedString,
    query: SharedString,
    backend: SharedString,
}

impl LauncherView {
    #[must_use]
    pub fn new(backend: impl Into<SharedString>, cx: &mut Context<Self>) -> Self {
        Self {
            focus_handle: cx.focus_handle(),
            plugin: "launch".into(),
            query: "".into(),
            backend: backend.into(),
        }
    }

    pub fn apply_request(&mut self, request: &CommandRequest, cx: &mut Context<Self>) {
        if let Some(plugin) = &request.plugin {
            self.plugin = plugin.clone().into();
        }
        if let Some(query) = &request.query {
            self.query = query.clone().into();
        }
        cx.notify();
    }

    pub fn focus(&self, window: &mut Window) {
        self.focus_handle.focus(window);
    }
}

impl Focusable for LauncherView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for LauncherView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let query = if self.query.is_empty() {
            SharedString::from("Search applications and commands")
        } else {
            self.query.clone()
        };

        div()
            .track_focus(&self.focus_handle(cx))
            .size_full()
            .p_3()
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
                    .bg(hsla(0.58, 0.08, 0.10, 0.60))
                    .shadow_md()
                    .child(
                        div()
                            .h(px(64.0))
                            .w_full()
                            .px_4()
                            .flex()
                            .items_center()
                            .border_b_1()
                            .border_color(hsla(0.0, 0.0, 1.0, 0.12))
                            .text_lg()
                            .child(query),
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

/// Opens the resident launcher window.
///
/// # Errors
///
/// Returns an error when GPUI cannot create the native window.
pub fn open_launcher_window(
    cx: &mut App,
    backend: impl Into<SharedString>,
    focus: bool,
) -> anyhow::Result<WindowHandle<LauncherView>> {
    let bounds = Bounds::centered(None, size(px(WINDOW_WIDTH), px(WINDOW_HEIGHT)), cx);
    let backend = backend.into();
    cx.open_window(
        WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            titlebar: None,
            window_background: WindowBackgroundAppearance::Transparent,
            focus,
            show: true,
            kind: WindowKind::Normal,
            is_movable: true,
            app_id: Some(APP_ID.to_owned()),
            window_decorations: Some(WindowDecorations::Client),
            ..Default::default()
        },
        move |_window, cx| cx.new(|cx| LauncherView::new(backend, cx)),
    )
}
