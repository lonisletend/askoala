//! Example external plugin. Copy this crate and `plugin.toml` to start a new
//! plugin; see `plugins/hello/README.md`.

use std::{process::ExitCode, thread, time::Duration};

use askoala_plugin_sdk::{
    Host, InvokeOutcome, Plugin, Query, SubmitResult,
    view::{self, Action, Detail, Form, FormField, ListItem, ListView, Status, View},
};
use serde_json::json;

const COUNTER: &str = "greetings";
const GREETING: &str = "greeting";
const GREETING_FORM: &str = "greeting";

struct Hello;

fn greeting_count(host: &Host) -> u64 {
    host.storage_get(COUNTER)
        .ok()
        .flatten()
        .and_then(|value| value.as_u64())
        .unwrap_or(0)
}

impl Plugin for Hello {
    #[allow(clippy::too_many_lines, reason = "an example that shows every feature")]
    fn query(&self, text: &str, query: &Query) {
        if query.command() == "counter" {
            counter(query);
            return;
        }
        // Settings declared in plugin.toml; the host keeps them current.
        let host = query.host();
        let default_name = host.setting_str("name");
        let name = if text.trim().is_empty() {
            default_name.as_str()
        } else {
            text.trim()
        };
        let repeat = host
            .setting("repeat")
            .and_then(|value| value.as_u64())
            .unwrap_or(1)
            .clamp(1, 5);
        let mark = if host.setting_str("style") == "excited" {
            "!!!"
        } else {
            "!"
        };
        let token_length = host.setting_str("token").chars().count();
        let name = std::iter::repeat_n(name, usize::try_from(repeat).unwrap_or(1))
            .collect::<Vec<_>>()
            .join(" ");
        let name = name.as_str();
        let count = greeting_count(query.host());
        let greeting = query
            .host()
            .storage_get(GREETING)
            .ok()
            .flatten()
            .and_then(|value| value.as_str().map(str::to_owned))
            .unwrap_or_else(|| "Hello".to_owned());
        let mut items = vec![
            ListItem {
                id: "greet".to_owned(),
                title: format!("{greeting}, {name}{mark}"),
                subtitle: Some(format!("Greeted {count} times; Enter counts one more")),
                accessories: vec!["storage".to_owned()],
                detail: Some(Detail {
                    image: None,
                    body: "This item comes from a separate process speaking protocol v1.\n\n\
                         The counter lives in the plugin's private storage, reached through \
                         the host's storage capability."
                        .to_owned(),
                    metadata: vec![
                        ("Greetings".to_owned(), count.to_string()),
                        // Never render a secret; its length shows it arrived.
                        ("Token".to_owned(), format!("{token_length} characters")),
                    ],
                }),
                actions: vec![
                    Action::provider("greet", "Count Greeting"),
                    Action::copy(format!("{greeting}, {name}{mark}")),
                    Action::provider("reset", "Reset Counter"),
                    // Forms are declared in the view; the host renders them
                    // and calls `submit` below.
                    Action::form(
                        "change-greeting",
                        "Change Greeting…",
                        Form {
                            id: GREETING_FORM.to_owned(),
                            title: "Change Greeting".to_owned(),
                            description: Some("Example form from an external plugin.".to_owned()),
                            fields: vec![
                                FormField::text("greeting", "Greeting", greeting.clone())
                                    .placeholder("Hello")
                                    .required()
                                    .info("At most 20 characters."),
                            ],
                            submit_title: "Save".to_owned(),
                            destructive: false,
                            ..Form::default()
                        },
                    ),
                ],
                ..ListItem::default()
            },
            ListItem {
                id: "denied".to_owned(),
                title: "Try a capability that was not granted".to_owned(),
                subtitle: Some("Enter calls clipboard.read; the host must refuse".to_owned()),
                actions: vec![Action::provider("denied", "Call clipboard.read")],
                ..ListItem::default()
            },
        ];
        let render = |items: &Vec<ListItem>, status| {
            query.render(
                Some(View::List(ListView {
                    items: items.clone(),
                    show_detail: true,
                    ..ListView::default()
                })),
                status,
            )
        };
        if !render(&items, Status::Loading) {
            return;
        }
        // Stream a few slower results to show incremental rendering.
        for n in 1..=3 {
            thread::sleep(Duration::from_millis(250));
            if query.is_cancelled() {
                return;
            }
            items.push(ListItem {
                id: format!("late-{n}"),
                title: format!("Late result {n} for {name}"),
                subtitle: Some(format!("arrived after {} ms", n * 250)),
                actions: vec![Action::copy(format!("late {n}"))],
                ..ListItem::default()
            });
            let status = if n == 3 {
                Status::Ready
            } else {
                Status::Loading
            };
            render(&items, status);
        }
    }

    fn invoke(
        &self,
        _command: &str,
        _item_id: &str,
        action_id: &str,
        host: &Host,
    ) -> InvokeOutcome {
        match action_id {
            "greet" => {
                let count = greeting_count(host) + 1;
                if let Err(error) = host.storage_set(COUNTER, &json!(count)) {
                    eprintln!("hello: cannot store counter: {error}");
                }
                InvokeOutcome::Refresh
            }
            "reset" => {
                let _ = host.storage_delete(COUNTER);
                InvokeOutcome::Refresh
            }
            "denied" => {
                match host.call("clipboard.read", "get", json!({})) {
                    Ok(_) => eprintln!("hello: unexpected: clipboard.read was allowed"),
                    Err(error) => eprintln!("hello: host refused as expected: {error}"),
                }
                InvokeOutcome::KeepOpen
            }
            _ => InvokeOutcome::Close,
        }
    }

    fn submit(
        &self,
        _command: &str,
        form_id: &str,
        values: &view::FormValues,
        host: &Host,
    ) -> SubmitResult {
        let error = |field: &str, message: &str| SubmitResult {
            outcome: InvokeOutcome::KeepOpen,
            errors: [(field.to_owned(), message.to_owned())].into(),
        };
        if form_id != GREETING_FORM {
            return error("", "unknown form");
        }
        let greeting = values
            .get("greeting")
            .map(view::FieldValue::as_text)
            .unwrap_or_default();
        if greeting.chars().count() > 20 {
            return error("greeting", "Use at most 20 characters");
        }
        if let Err(problem) = host.storage_set(GREETING, &json!(greeting)) {
            return error("", &format!("Cannot save: {problem}"));
        }
        SubmitResult {
            outcome: InvokeOutcome::Refresh,
            errors: std::collections::BTreeMap::new(),
        }
    }
}

/// The `counter` command: same process and storage as `greet`.
fn counter(query: &Query) {
    let count = greeting_count(query.host());
    let item = ListItem {
        id: "counter".to_owned(),
        title: format!("Greeted {count} times"),
        subtitle: Some("Enter resets the counter".to_owned()),
        actions: vec![Action::provider("reset", "Reset Counter")],
        ..ListItem::default()
    };
    query.render(
        Some(View::List(ListView {
            items: vec![item],
            ..ListView::default()
        })),
        Status::Ready,
    );
}

fn main() -> ExitCode {
    askoala_plugin_sdk::run(Hello)
}
