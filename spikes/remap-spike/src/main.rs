//! Spike: resident GPUI process that unmaps its window on hide and opens a
//! new one on show, the lifecycle used by GTK4/Qt launchers on GNOME Wayland.
//!
//! `remap-spike daemon` runs the resident process; `remap-spike toggle|show|
//! hide|status|quit` talks to it over a Unix socket.

use std::{
    cell::RefCell,
    env,
    io::{BufRead, BufReader, Write},
    os::unix::net::{UnixListener, UnixStream},
    path::PathBuf,
    process::ExitCode,
    rc::Rc,
    thread,
    time::Instant,
};

use futures::{
    channel::{mpsc, oneshot},
    StreamExt,
};
use gpui::{
    div, hsla, prelude::*, px, size, App, Application, Bounds, Context, FocusHandle, KeyDownEvent,
    Subscription, Window, WindowBackgroundAppearance, WindowBounds, WindowDecorations,
    WindowHandle, WindowKind, WindowOptions,
};

const APP_ID: &str = "com.lonestack.askoala.RemapSpike";
const KEEP_ALIVE_ENV: &str = "GPUI_KEEP_ALIVE_WITHOUT_WINDOWS";

fn socket_path() -> PathBuf {
    let runtime = env::var_os("XDG_RUNTIME_DIR").unwrap_or_else(|| "/tmp".into());
    PathBuf::from(runtime).join("askoala-remap-spike.sock")
}

struct Request {
    command: String,
    reply: oneshot::Sender<String>,
}

#[derive(Default)]
struct Timing {
    first_frame_ms: Option<f64>,
    active_ms: Option<f64>,
}

#[derive(Default)]
struct State {
    window: Option<WindowHandle<LauncherView>>,
    shows: u32,
    hides: u32,
    focus_loss_hides: u32,
    last: Timing,
    first_frame_samples: Vec<f64>,
    active_samples: Vec<f64>,
}

type Shared = Rc<RefCell<State>>;

fn main() -> ExitCode {
    let mut args = env::args().skip(1);
    match args.next().as_deref() {
        Some("daemon") => {
            daemon();
            ExitCode::SUCCESS
        }
        Some(command @ ("toggle" | "show" | "hide" | "status" | "quit")) => client(command),
        _ => {
            eprintln!("usage: remap-spike daemon|toggle|show|hide|status|quit");
            ExitCode::from(2)
        }
    }
}

fn client(command: &str) -> ExitCode {
    let Ok(mut stream) = UnixStream::connect(socket_path()) else {
        eprintln!("remap-spike: daemon is not running");
        return ExitCode::from(3);
    };
    if writeln!(stream, "{command}").is_err() {
        return ExitCode::from(1);
    }
    let mut reply = String::new();
    if BufReader::new(stream).read_line(&mut reply).is_err() {
        return ExitCode::from(1);
    }
    println!("{}", reply.trim_end());
    ExitCode::SUCCESS
}

fn daemon() {
    // Edition 2021: set before any thread starts; read by the patched GPUI.
    env::set_var(KEEP_ALIVE_ENV, "1");

    let path = socket_path();
    let _ = std::fs::remove_file(&path);
    let listener = UnixListener::bind(&path).expect("failed to bind spike socket");
    let (sender, mut receiver) = mpsc::unbounded::<Request>();

    thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let mut line = String::new();
            let mut reader = BufReader::new(&stream);
            if reader.read_line(&mut line).is_err() {
                continue;
            }
            let (reply, response) = oneshot::channel();
            let request = Request {
                command: line.trim().to_owned(),
                reply,
            };
            if sender.unbounded_send(request).is_err() {
                break;
            }
            let answer = futures::executor::block_on(response).unwrap_or_else(|_| "dropped".into());
            let _ = writeln!(&stream, "{answer}");
        }
    });

    Application::new().run(move |cx: &mut App| {
        eprintln!("SPIKE daemon ready pid={} windows=0", std::process::id());
        let state: Shared = Rc::default();
        cx.spawn(async move |cx| {
            while let Some(request) = receiver.next().await {
                let state = state.clone();
                let answer = cx
                    .update(|cx| handle(&request.command, &state, cx))
                    .unwrap_or_else(|error| format!("error {error:#}"));
                let _ = request.reply.send(answer);
            }
        })
        .detach();
    });
    eprintln!("SPIKE event loop stopped");
}

fn handle(command: &str, state: &Shared, cx: &mut App) -> String {
    match command {
        "toggle" if state.borrow().window.is_some() => hide(state, cx),
        "toggle" | "show" => show(state, cx),
        "hide" => hide(state, cx),
        "status" => status(state),
        "quit" => {
            cx.quit();
            "quitting".into()
        }
        other => format!("unknown command {other}"),
    }
}

fn show(state: &Shared, cx: &mut App) -> String {
    if let Some(window) = state.borrow().window {
        let _ = window.update(cx, |_, window, _| window.activate_window());
        return "already-visible".into();
    }
    let opened_at = Instant::now();
    let number = {
        let mut state = state.borrow_mut();
        state.shows += 1;
        state.last = Timing::default();
        state.shows
    };
    let bounds = Bounds::centered(None, size(px(720.0), px(360.0)), cx);
    let shared = state.clone();
    let result = cx.open_window(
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
            let view = cx.new(|cx| LauncherView::new(shared, number, opened_at, window, cx));
            view.read(cx).focus_handle.focus(window);
            view
        },
    );
    match result {
        Ok(window) => {
            state.borrow_mut().window = Some(window);
            format!("shown #{number} open_window={:.1}ms", ms(opened_at))
        }
        Err(error) => format!("error {error:#}"),
    }
}

fn hide(state: &Shared, cx: &mut App) -> String {
    let Some(window) = state.borrow_mut().window.take() else {
        return "already-hidden".into();
    };
    state.borrow_mut().hides += 1;
    let _ = window.update(cx, |_, window, _| window.remove_window());
    "hidden".into()
}

fn status(state: &Shared) -> String {
    let state = state.borrow();
    format!(
        "windows={} shows={} hides={} focus_loss_hides={} last_first_frame_ms={} last_active_ms={} \
         first_frame_ms(p50/p95/max)={} active_ms(p50/p95/max)={} rss_kib={}",
        u8::from(state.window.is_some()),
        state.shows,
        state.hides,
        state.focus_loss_hides,
        fmt(state.last.first_frame_ms),
        fmt(state.last.active_ms),
        percentiles(&state.first_frame_samples),
        percentiles(&state.active_samples),
        rss_kib(),
    )
}

struct LauncherView {
    focus_handle: FocusHandle,
    state: Shared,
    number: u32,
    typed: String,
    was_active: bool,
    _activation: Subscription,
}

impl LauncherView {
    fn new(
        state: Shared,
        number: u32,
        opened_at: Instant,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let frame_state = state.clone();
        window.on_next_frame(move |_, _| {
            let elapsed = ms(opened_at);
            let mut state = frame_state.borrow_mut();
            state.last.first_frame_ms = Some(elapsed);
            state.first_frame_samples.push(elapsed);
            eprintln!("SPIKE show #{number} first_frame={elapsed:.1}ms");
        });
        let activation = cx.observe_window_activation(window, move |view, window, _cx| {
            eprintln!(
                "SPIKE show #{number} activation active={} focused={}",
                window.is_window_active(),
                view.focus_handle.is_focused(window)
            );
            if window.is_window_active() {
                if !view.was_active {
                    view.was_active = true;
                    let elapsed = ms(opened_at);
                    let mut state = view.state.borrow_mut();
                    state.last.active_ms = Some(elapsed);
                    state.active_samples.push(elapsed);
                    eprintln!("SPIKE show #{number} active={elapsed:.1}ms");
                }
            } else if view.was_active && env::var_os("SPIKE_NO_AUTOHIDE").is_none() {
                // Launcher behaviour: losing focus closes the window.
                let mut state = view.state.borrow_mut();
                if state.window.take().is_some() {
                    state.hides += 1;
                    state.focus_loss_hides += 1;
                    eprintln!("SPIKE show #{number} hidden on focus loss");
                    window.remove_window();
                }
            }
        });
        Self {
            focus_handle: cx.focus_handle(),
            state,
            number,
            typed: String::new(),
            was_active: false,
            _activation: activation,
        }
    }

    fn on_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        eprintln!("SPIKE show #{} key {:?}", self.number, event.keystroke.key);
        if event.keystroke.key == "escape" {
            let mut state = self.state.borrow_mut();
            if state.window.take().is_some() {
                state.hides += 1;
                window.remove_window();
            }
            return;
        }
        if event.keystroke.key == "backspace" {
            self.typed.pop();
        } else if let Some(text) = &event.keystroke.key_char {
            self.typed.push_str(text);
        }
        cx.notify();
    }
}

impl Render for LauncherView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let timing = {
            let state = self.state.borrow();
            format!(
                "first frame {} ms · active {} ms",
                fmt(state.last.first_frame_ms),
                fmt(state.last.active_ms)
            )
        };
        div()
            .track_focus(&self.focus_handle)
            .on_key_down(cx.listener(Self::on_key))
            .size_full()
            .flex()
            .flex_col()
            .gap_3()
            .p_4()
            .rounded_md()
            .bg(hsla(0.58, 0.08, 0.10, 0.88))
            .text_color(hsla(0.0, 0.0, 0.95, 1.0))
            .child(div().text_xl().child(if self.typed.is_empty() {
                "Type to test keyboard focus".to_owned()
            } else {
                self.typed.clone()
            }))
            .child(format!("remap spike · show #{}", self.number))
            .child(timing)
            .child("Esc hides · focus loss hides")
    }
}

fn ms(since: Instant) -> f64 {
    since.elapsed().as_secs_f64() * 1000.0
}

fn fmt(value: Option<f64>) -> String {
    value.map_or_else(|| "-".to_owned(), |value| format!("{value:.1}"))
}

fn percentiles(samples: &[f64]) -> String {
    if samples.is_empty() {
        return "-".into();
    }
    let mut sorted = samples.to_vec();
    sorted.sort_by(f64::total_cmp);
    let at = |q: f64| sorted[((sorted.len() - 1) as f64 * q).round() as usize];
    format!("{:.1}/{:.1}/{:.1}", at(0.5), at(0.95), sorted[sorted.len() - 1])
}

fn rss_kib() -> u64 {
    std::fs::read_to_string("/proc/self/status")
        .ok()
        .and_then(|status| {
            status
                .lines()
                .find_map(|line| line.strip_prefix("VmRSS:"))
                .and_then(|value| value.trim().trim_end_matches(" kB").trim().parse().ok())
        })
        .unwrap_or(0)
}
