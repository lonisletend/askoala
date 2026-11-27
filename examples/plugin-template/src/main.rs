//! Askoala plugin template: `wc <text>` counts words and characters, and
//! remembers how many texts were copied through the `storage` capability.

use std::process::ExitCode;

use askoala_plugin_sdk::{
    Host, InvokeOutcome, Plugin, Query,
    view::{Action, Detail, ListItem, ListView, Status, View},
};
use serde_json::json;

const COPIED: &str = "copied";

struct WordCount;

impl Plugin for WordCount {
    fn query(&self, text: &str, query: &Query) {
        let words = text.split_whitespace().count();
        let characters = text.chars().count();
        let copied = query
            .host()
            .storage_get(COPIED)
            .ok()
            .flatten()
            .and_then(|value| value.as_u64())
            .unwrap_or(0);
        let mut summary = format!("{words} words, {characters} characters");
        // An optional setting from plugin.toml.
        if query.host().setting("count_lines") == Some(json!(true)) {
            summary.push_str(&format!(", {} lines", text.lines().count()));
        }
        let item = ListItem {
            id: "count".to_owned(),
            title: summary.clone(),
            subtitle: Some(format!("Enter copies the counts ({copied} copied so far)")),
            detail: Some(Detail {
                image: None,
                body: text.to_owned(),
                metadata: vec![
                    ("Words".to_owned(), words.to_string()),
                    ("Characters".to_owned(), characters.to_string()),
                    ("Lines".to_owned(), text.lines().count().to_string()),
                ],
            }),
            actions: vec![
                Action::provider("count-copy", "Remember and Copy"),
                Action::copy(summary),
            ],
            ..ListItem::default()
        };
        query.render(
            Some(View::List(ListView {
                items: vec![item],
                show_detail: true,
                ..ListView::default()
            })),
            Status::Ready,
        );
    }

    fn invoke(&self, _command: &str, _item_id: &str, action_id: &str, host: &Host) -> InvokeOutcome {
        if action_id != "count-copy" {
            return InvokeOutcome::Close;
        }
        let copied = host
            .storage_get(COPIED)
            .ok()
            .flatten()
            .and_then(|value| value.as_u64())
            .unwrap_or(0);
        // Without the storage grant the call fails; the plugin keeps working.
        if let Err(error) = host.storage_set(COPIED, &json!(copied + 1)) {
            eprintln!("word-count: cannot store the counter: {error}");
        }
        InvokeOutcome::Refresh
    }
}

fn main() -> ExitCode {
    askoala_plugin_sdk::run(WordCount)
}
