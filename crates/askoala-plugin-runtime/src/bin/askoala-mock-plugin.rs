//! Protocol test double for the runtime tests. The first argument picks a
//! behaviour; several misbehave on purpose, so this speaks the protocol by
//! hand instead of using the SDK.

use std::{
    io::{self, BufReader, Write},
    process::ExitCode,
    sync::{Arc, Mutex},
    thread,
    time::Duration,
};

use askoala_protocol::{
    framing::{read_frame, write_frame},
    message::{
        HostCallParams, Incoming, InitializeParams, InitializeResult, InvokeOutcome, InvokeResult,
        Message, PROTOCOL_VERSION, QueryParams, RenderParams, SettingsParams, SubmitParams,
        SubmitResult, method, params,
    },
    view::{ListItem, ListView, Status, View},
};
use serde_json::{Value, json};

type Out = Arc<Mutex<io::Stdout>>;

fn send(out: &Out, message: &Message) {
    let mut stdout = out.lock().unwrap();
    let _ = write_frame(&mut *stdout, &message.encode());
}

fn render(out: &Out, query_id: u64, titles: &[String]) {
    let items = titles
        .iter()
        .map(|title| ListItem {
            id: title.clone(),
            title: title.clone(),
            ..ListItem::default()
        })
        .collect();
    send(
        out,
        &Message::notification(
            method::RENDER,
            RenderParams {
                query_id,
                view: Some(View::List(ListView {
                    items,
                    ..ListView::default()
                })),
                status: Status::Ready,
            },
        ),
    );
}

#[allow(
    clippy::too_many_lines,
    reason = "one flat switch of test behaviours reads best"
)]
fn main() -> ExitCode {
    let mode = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "normal".to_owned());
    let out: Out = Arc::new(Mutex::new(io::stdout()));
    let mut stdin = BufReader::new(io::stdin().lock());
    let mut next_call = 1000_u64;
    let settings = Mutex::new(Value::Null);
    eprintln!("mock plugin started in {mode} mode");

    loop {
        let Ok(body) = read_frame(&mut stdin) else {
            return ExitCode::SUCCESS;
        };
        let Ok(message) = Message::decode(&body) else {
            continue;
        };
        match message {
            Incoming::Request {
                id,
                method,
                params: value,
            } if method == method::INITIALIZE => {
                if let Ok(init) = params::<InitializeParams>(value) {
                    *settings.lock().unwrap() = Value::Object(init.settings);
                }
                match mode.as_str() {
                    "slow_init" => thread::sleep(Duration::from_secs(30)),
                    "crash_on_start" => return ExitCode::from(7),
                    _ => {
                        let version = if mode == "bad_protocol" {
                            99
                        } else {
                            PROTOCOL_VERSION
                        };
                        send(
                            &out,
                            &Message::response(
                                id,
                                Ok(json!(InitializeResult {
                                    protocol_version: version,
                                    plugin_version: "mock".to_owned(),
                                    live_settings: mode == "live_settings",
                                })),
                            ),
                        );
                    }
                }
            }
            Incoming::Request { id, method, .. } if method == method::INVOKE => {
                if mode == "slow_invoke" {
                    thread::sleep(Duration::from_secs(30));
                }
                send(
                    &out,
                    &Message::response(
                        id,
                        Ok(json!(InvokeResult {
                            outcome: InvokeOutcome::Refresh
                        })),
                    ),
                );
            }
            Incoming::Request {
                id,
                method,
                params: value,
            } if method == method::SUBMIT => {
                // Requires a non-empty "name"; echoes the form id in the error.
                let submit: SubmitParams = params(value).unwrap();
                let name = submit
                    .values
                    .get("name")
                    .map(|value| value.as_text().to_owned());
                let result = if submit.form_id == "test-notice" {
                    SubmitResult::notice(format!(
                        "Verified {}",
                        name.as_deref().unwrap_or_default()
                    ))
                } else if name.as_deref().unwrap_or_default().is_empty() {
                    SubmitResult::error("name", format!("{} needs a name", submit.form_id))
                } else {
                    SubmitResult::done(InvokeOutcome::Refresh)
                };
                send(&out, &Message::response(id, Ok(json!(result))));
            }
            Incoming::Request { id, .. } => send(&out, &Message::response(id, Ok(Value::Null))),
            Incoming::Notification {
                method,
                params: value,
            } if method == method::SETTINGS => {
                if let Ok(update) = params::<SettingsParams>(value) {
                    *settings.lock().unwrap() = Value::Object(update.settings);
                }
            }
            Incoming::Notification {
                method,
                params: value,
            } if method == method::QUERY => {
                let query: QueryParams = params(value).unwrap();
                match mode.as_str() {
                    "crash_on_query" => return ExitCode::from(3),
                    "invalid_json" => {
                        let mut stdout = out.lock().unwrap();
                        let _ = write_frame(&mut *stdout, b"this is not json");
                    }
                    "oversized_frame" => {
                        let mut stdout = out.lock().unwrap();
                        let _ = write!(stdout, "Content-Length: {}\r\n\r\n", 64 * 1024 * 1024);
                        let _ = stdout.flush();
                    }
                    "too_many_items" => {
                        let titles: Vec<String> = (0..20_001).map(|n| n.to_string()).collect();
                        render(&out, query.query_id, &titles);
                    }
                    "delay_odd" => {
                        // Odd queries answer late, after the next query's answer.
                        let out = Arc::clone(&out);
                        thread::spawn(move || {
                            if query.query_id % 2 == 1 {
                                thread::sleep(Duration::from_millis(300));
                            }
                            render(
                                &out,
                                query.query_id,
                                &[format!("answer {}", query.query_id)],
                            );
                        });
                    }
                    "ai_service" => {
                        let calls = [
                            (
                                "ai",
                                "complete",
                                json!({"messages": [{"role": "user", "content": query.text}]}),
                            ),
                            ("clipboard", "paste_target", json!({})),
                        ];
                        for (capability, call_method, call_params) in calls {
                            next_call += 1;
                            send(
                                &out,
                                &Message::request(
                                    next_call,
                                    method::HOST_CALL,
                                    HostCallParams {
                                        capability: capability.to_owned(),
                                        method: call_method.to_owned(),
                                        params: call_params,
                                    },
                                ),
                            );
                        }
                        let mut by_id = std::collections::BTreeMap::new();
                        while by_id.len() < 2 {
                            let Ok(body) = read_frame(&mut stdin) else {
                                return ExitCode::FAILURE;
                            };
                            if let Ok(Incoming::Response { id, result }) = Message::decode(&body) {
                                by_id.insert(
                                    id,
                                    match result {
                                        Ok(value) => format!("ok {value}"),
                                        Err(error) => format!("error {}", error.code),
                                    },
                                );
                            }
                        }
                        let titles: Vec<String> = by_id.into_values().collect();
                        render(&out, query.query_id, &titles);
                    }
                    "host_calls" => {
                        let calls = [
                            ("storage", "set", json!({"key": "k", "value": query.text})),
                            ("storage", "get", json!({"key": "k"})),
                            ("clipboard.read", "get", json!({})),
                        ];
                        for (capability, call_method, call_params) in calls {
                            next_call += 1;
                            send(
                                &out,
                                &Message::request(
                                    next_call,
                                    method::HOST_CALL,
                                    HostCallParams {
                                        capability: capability.to_owned(),
                                        method: call_method.to_owned(),
                                        params: call_params,
                                    },
                                ),
                            );
                        }
                        // Answers come back in order; summarize them in one render.
                        let mut titles = Vec::new();
                        while titles.len() < 3 {
                            let Ok(body) = read_frame(&mut stdin) else {
                                return ExitCode::FAILURE;
                            };
                            if let Ok(Incoming::Response { result, .. }) = Message::decode(&body) {
                                titles.push(match result {
                                    Ok(value) => format!("ok {value}"),
                                    Err(error) => format!("error {}", error.code),
                                });
                            }
                        }
                        render(&out, query.query_id, &titles);
                    }
                    "live_settings" | "settings" => {
                        let token = settings.lock().unwrap()["token"]
                            .as_str()
                            .unwrap_or("-")
                            .to_owned();
                        render(
                            &out,
                            query.query_id,
                            &[format!("token {token} pid {}", std::process::id())],
                        );
                    }
                    "hog" => {
                        // Touch memory until the cgroup limit stops us.
                        let mut chunks: Vec<Vec<u8>> = Vec::new();
                        loop {
                            chunks.push(vec![1_u8; 16 * 1024 * 1024]);
                            std::hint::black_box(&chunks);
                        }
                    }
                    "probe" => {
                        // What the sandbox lets through: the query names a
                        // file to read; interfaces show network access.
                        let read = match std::fs::read(&query.text) {
                            Ok(_) => "read ok".to_owned(),
                            Err(error) => format!("read {:?}", error.kind()),
                        };
                        let interfaces = std::fs::read_to_string("/proc/net/dev")
                            .map(|table| {
                                table
                                    .lines()
                                    .skip(2)
                                    .filter_map(|line| line.split(':').next())
                                    .map(str::trim)
                                    .collect::<Vec<_>>()
                                    .join(",")
                            })
                            .unwrap_or_default();
                        let home = std::env::var("HOME").unwrap_or_default();
                        render(
                            &out,
                            query.query_id,
                            &[read, format!("net {interfaces}"), format!("home {home}")],
                        );
                    }
                    "commands" => render(
                        &out,
                        query.query_id,
                        &[format!(
                            "{} {} pid {}",
                            query.command,
                            query.text,
                            std::process::id()
                        )],
                    ),
                    _ => render(&out, query.query_id, &[format!("echo {}", query.text)]),
                }
            }
            Incoming::Notification { .. } | Incoming::Response { .. } => {}
        }
    }
}
