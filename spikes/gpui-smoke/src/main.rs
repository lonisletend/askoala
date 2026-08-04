use gpui::{
    App, Application, Bounds, ClipboardItem, Context, Render, Timer, Window,
    WindowBackgroundAppearance, WindowBounds, WindowDecorations, WindowKind, WindowOptions, div,
    hsla, prelude::*, px, size,
};
use std::{env, time::Duration};

mod text_input;

use text_input::TextInput;

const WINDOW_WIDTH: f32 = 720.0;
const WINDOW_HEIGHT: f32 = 360.0;
const CLIPBOARD_PROBE_TEXT: &str = "askoala-p0-clipboard-probe";

#[derive(Clone, Copy)]
struct SpikeOptions {
    background: WindowBackgroundAppearance,
    clipboard_probe: bool,
    exit_after_diagnostics: bool,
}

impl SpikeOptions {
    fn from_args() -> Self {
        let arguments: Vec<_> = env::args().skip(1).collect();
        Self {
            background: if arguments.iter().any(|argument| argument == "--blurred") {
                WindowBackgroundAppearance::Blurred
            } else {
                WindowBackgroundAppearance::Transparent
            },
            clipboard_probe: arguments
                .iter()
                .any(|argument| argument == "--clipboard-probe"),
            exit_after_diagnostics: arguments
                .iter()
                .any(|argument| argument == "--exit-after-diagnostics"),
        }
    }
}

struct SmokeView {
    input: gpui::Entity<TextInput>,
    renderer: String,
}

impl SmokeView {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let input = cx.new(|cx| TextInput::new("搜索应用或输入中文以验证 IME", cx));

        let renderer = window.gpu_specs().map_or_else(
            || "GPU information unavailable".to_owned(),
            |specs| {
                format!(
                    "{} / {}{}",
                    specs.device_name,
                    specs.driver_name,
                    if specs.is_software_emulated {
                        " (software)"
                    } else {
                        ""
                    }
                )
            },
        );
        eprintln!("ASKOALA_P0_RENDERER={renderer}");

        Self { input, renderer }
    }
}

impl Render for SmokeView {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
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
                    .border_color(hsla(0.0, 0.0, 1.0, 0.14))
                    .bg(hsla(0.62, 0.18, 0.12, 0.58))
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
                            .child(self.input.clone()),
                    )
                    .child(
                        div()
                            .flex_1()
                            .p_4()
                            .flex()
                            .flex_col()
                            .gap_3()
                            .child(div().text_lg().child("Askoala P0 GPUI smoke test"))
                            .child(
                                div()
                                    .text_sm()
                                    .text_color(hsla(0.0, 0.0, 0.72, 1.0))
                                    .child("Fedora 42 / GNOME / native Wayland"),
                            )
                            .child(format!("Renderer: {}", self.renderer))
                            .child("Transparent composition and xdg_toplevel are active."),
                    ),
            )
    }
}

fn log_displays(cx: &App) {
    let displays = cx.displays();
    eprintln!("ASKOALA_P0_DISPLAY_COUNT={}", displays.len());
    for (index, display) in displays.into_iter().enumerate() {
        eprintln!(
            "ASKOALA_P0_DISPLAY_{index}={:?};uuid={:?}",
            display.bounds(),
            display.uuid()
        );
    }
}

fn main() {
    let options = SpikeOptions::from_args();

    Application::new().run(move |cx: &mut App| {
        text_input::bind_keys(cx);

        let bounds = Bounds::centered(None, size(px(WINDOW_WIDTH), px(WINDOW_HEIGHT)), cx);

        let window = cx
            .open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(bounds)),
                    titlebar: None,
                    window_background: options.background,
                    focus: true,
                    show: true,
                    kind: WindowKind::Normal,
                    is_movable: true,
                    app_id: Some("io.askoala.Askoala.P0".to_owned()),
                    window_decorations: Some(WindowDecorations::Client),
                    ..Default::default()
                },
                |window, cx| cx.new(|cx| SmokeView::new(window, cx)),
            )
            .expect("failed to create the GPUI smoke-test window");

        window
            .update(cx, |view, window, cx| {
                view.input.update(cx, |input, _| input.focus(window));
                window.activate_window();
            })
            .expect("failed to activate the GPUI smoke-test window");
        cx.activate(true);

        let diagnostics_window = window;
        cx.spawn(async move |cx| {
            let diagnostics_delay = if options.clipboard_probe {
                eprintln!("ASKOALA_P0_CLIPBOARD_PROBE=waiting_for_focus_and_keypress");
                Duration::from_secs(5)
            } else {
                Duration::from_secs(1)
            };
            Timer::after(diagnostics_delay).await;
            let result = cx.update(|cx| {
                log_displays(cx);
                diagnostics_window
                    .update(cx, |_view, window, cx| {
                        let display = window.display(cx);
                        eprintln!(
                            "ASKOALA_P0_WINDOW=bounds:{:?};scale:{};display:{:?}",
                            window.bounds(),
                            window.scale_factor(),
                            display.as_ref().map(|display| display.id())
                        );
                    })
                    .ok();

                if options.clipboard_probe {
                    cx.write_to_clipboard(ClipboardItem::new_string(
                        CLIPBOARD_PROBE_TEXT.to_owned(),
                    ));
                }
            });
            if let Err(error) = result {
                eprintln!("ASKOALA_P0_DIAGNOSTICS_ERROR={error:#}");
            }

            if options.clipboard_probe {
                Timer::after(Duration::from_millis(500)).await;
                match cx.update(|cx| {
                    let clipboard_text = cx.read_from_clipboard().and_then(|item| item.text());
                    if clipboard_text.as_deref() == Some(CLIPBOARD_PROBE_TEXT) {
                        "ok"
                    } else {
                        "failed"
                    }
                }) {
                    Ok(status) => eprintln!("ASKOALA_P0_CLIPBOARD_PROBE={status}"),
                    Err(error) => eprintln!("ASKOALA_P0_CLIPBOARD_ERROR={error:#}"),
                }
            }

            if options.exit_after_diagnostics {
                Timer::after(Duration::from_secs(1)).await;
                if let Err(error) = cx.update(|cx| cx.quit()) {
                    eprintln!("ASKOALA_P0_EXIT_ERROR={error:#}");
                }
            }
        })
        .detach();
    });
}
