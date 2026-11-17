//! Example external plugin. Copy this crate and `plugin.toml` to start a new
//! plugin; see `plugins/hello/README.md`.

use std::{process::ExitCode, thread, time::Duration};

use askoala_plugin_sdk::{
    Host, InvokeOutcome, Plugin, Query,
    view::{Action, Detail, ListItem, ListView, Status, View},
};
use serde_json::json;

const COUNTER: &str = "greetings";

struct Hello;

fn greeting_count(host: &Host) -> u64 {
    host.storage_get(COUNTER)
        .ok()
        .flatten()
        .and_then(|value| value.as_u64())
        .unwrap_or(0)
}

impl Plugin for Hello {
    fn query(&self, text: &str, query: &Query) {
        let name = if text.trim().is_empty() {
            "world"
        } else {
            text.trim()
        };
        let count = greeting_count(query.host());
        let mut items = vec![
            ListItem {
                id: "greet".to_owned(),
                title: format!("Hello, {name}!"),
                subtitle: Some(format!("Greeted {count} times; Enter counts one more")),
                accessories: vec!["storage".to_owned()],
                detail: Some(Detail {
                    body: "This item comes from a separate process speaking protocol v1.\n\n\
                         The counter lives in the plugin's private storage, reached through \
                         the host's storage capability."
                        .to_owned(),
                    metadata: vec![("Greetings".to_owned(), count.to_string())],
                }),
                actions: vec![
                    Action::provider("greet", "Count Greeting"),
                    Action::copy(format!("Hello, {name}!")),
                    Action::provider("reset", "Reset Counter"),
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

    fn invoke(&self, _item_id: &str, action_id: &str, host: &Host) -> InvokeOutcome {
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
}

fn main() -> ExitCode {
    askoala_plugin_sdk::run(Hello)
}
