//! In-memory providers for P2. They exercise every UI state the real
//! plugins will produce: filtering, a 10k-item list, long text, a detail
//! view, streaming, errors and required arguments. P4 replaces `launch`.

use std::{
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    thread,
    time::Duration,
};

use askoala_core::{
    provider::{ActionOutcome, ArgumentMode, CommandInfo, Provider, QueryContext},
    view::{Action, Detail, DetailView, Icon, ListItem, ListView, Status, View},
};
use tracing::info;

pub const ROOT_COMMAND: &str = "launch";

fn builtins() -> Vec<Arc<dyn Provider>> {
    vec![
        Arc::new(Numbers),
        Arc::new(Lorem),
        Arc::new(About),
        Arc::new(Stream),
        Arc::new(Flaky::default()),
        Arc::new(Echo),
    ]
}

/// Command ids external plugins must not take.
#[must_use]
pub fn reserved_ids() -> Vec<String> {
    std::iter::once(ROOT_COMMAND.to_owned())
        .chain(builtins().iter().map(|provider| provider.info().id))
        .collect()
}

/// All fake providers plus `extra` (external plugins); `launch` lists every
/// other command.
#[must_use]
pub fn providers(extra: Vec<Arc<dyn Provider>>) -> Vec<Arc<dyn Provider>> {
    let mut others = builtins();
    others.extend(extra);
    let commands = others.iter().map(|provider| provider.info()).collect();
    let mut all: Vec<Arc<dyn Provider>> = vec![Arc::new(Launch { commands })];
    all.extend(others);
    all
}

fn command(id: &str, name: &str, description: &str, aliases: &[&str], glyph: &str) -> CommandInfo {
    CommandInfo {
        id: id.to_owned(),
        name: name.to_owned(),
        description: description.to_owned(),
        aliases: aliases.iter().map(|alias| (*alias).to_owned()).collect(),
        argument_mode: ArgumentMode::Optional,
        icon: Some(Icon::Glyph(glyph.to_owned())),
    }
}

fn matches(haystack: &str, query: &str) -> bool {
    let query = query.trim().to_lowercase();
    query.is_empty() || haystack.to_lowercase().contains(&query)
}

#[allow(
    clippy::unnecessary_wraps,
    reason = "shaped like the view argument of QueryContext::send"
)]
fn list(items: Vec<ListItem>) -> Option<View> {
    Some(View::List(ListView {
        items,
        ..ListView::default()
    }))
}

struct Launch {
    commands: Vec<CommandInfo>,
}

const APPS: &[(&str, &str, &str)] = &[
    ("firefox", "Firefox", "Web Browser"),
    ("nautilus", "Files", "Access and organize files"),
    ("ptyxis", "Terminal", "Use the command line"),
    ("settings", "Settings", "Change system settings"),
    ("text-editor", "Text Editor", "Edit text files"),
    ("calculator", "Calculator", "Perform arithmetic"),
    ("zed", "Zed", "Code editor"),
    ("chrome", "Google Chrome", "Access the Internet"),
];

impl Provider for Launch {
    fn info(&self) -> CommandInfo {
        command(
            ROOT_COMMAND,
            "Search",
            "Applications and commands",
            &[],
            "⌕",
        )
    }

    fn query(&self, query: &str, cx: &QueryContext) {
        let commands = self
            .commands
            .iter()
            .filter(|command| matches(&format!("{} {}", command.name, command.id), query))
            .map(|command| ListItem {
                id: format!("command:{}", command.id),
                title: command.name.clone(),
                subtitle: Some(command.description.clone()),
                icon: command.icon.clone(),
                accessories: vec![format!(
                    "{} …",
                    command.aliases.first().unwrap_or(&command.id)
                )],
                actions: vec![Action::open_command(&command.id)],
                ..ListItem::default()
            });
        let apps = APPS.iter().filter(|(_, name, _)| matches(name, query)).map(
            |(id, name, description)| ListItem {
                id: format!("app:{id}"),
                title: (*name).to_owned(),
                subtitle: Some((*description).to_owned()),
                icon: Some(Icon::Glyph(name[..1].to_owned())),
                accessories: vec!["Application".to_owned()],
                actions: vec![
                    Action::provider("open", "Open Application"),
                    Action::copy(*name),
                ],
                ..ListItem::default()
            },
        );
        cx.send(list(apps.chain(commands).collect()), Status::Ready);
    }

    fn invoke(&self, item_id: &str, action_id: &str) -> ActionOutcome {
        info!(
            item_id,
            action_id, "fake launch action (no application is started in P2)"
        );
        ActionOutcome::CloseWindow
    }
}

/// 10 000 items to check virtual scrolling and filtering speed.
struct Numbers;

impl Provider for Numbers {
    fn info(&self) -> CommandInfo {
        command(
            "numbers",
            "Numbers",
            "Ten thousand list items",
            &["num"],
            "#",
        )
    }

    fn query(&self, query: &str, cx: &QueryContext) {
        let items = (1..=10_000)
            .map(|n| format!("Item {n:05}"))
            .filter(|title| matches(title, query))
            .map(|title| ListItem {
                id: title.clone(),
                subtitle: Some(format!("{} characters", title.len())),
                actions: vec![Action::copy(&title)],
                accessories: vec![format!("#{}", &title[5..])],
                title,
                ..ListItem::default()
            })
            .collect();
        cx.send(list(items), Status::Ready);
    }
}

const LONG_TEXT: &str = "Askoala renders provider output declaratively. This paragraph is intentionally long so the detail pane must wrap it across many lines without overlapping the list, the footer or the input. 中文文本同样需要正确换行，不能溢出边界，也不能与左侧列表重叠。";

/// List with a detail pane, long titles and long bodies.
struct Lorem;

impl Provider for Lorem {
    fn info(&self) -> CommandInfo {
        command(
            "lorem",
            "Long Text",
            "List with detail pane and long text",
            &["detail"],
            "¶",
        )
    }

    fn query(&self, query: &str, cx: &QueryContext) {
        let items = (1..=40)
            .map(|n| ListItem {
                id: format!("lorem-{n}"),
                title: format!(
                    "Entry {n} with a deliberately long title that must be truncated in the list"
                ),
                subtitle: Some(
                    "Subtitles are truncated too, even when they are very long".to_owned(),
                ),
                icon: Some(Icon::Glyph("¶".to_owned())),
                detail: Some(Detail {
                    body: std::iter::repeat_n(LONG_TEXT, n % 4 + 1)
                        .collect::<Vec<_>>()
                        .join("\n\n"),
                    metadata: vec![
                        ("Entry".to_owned(), n.to_string()),
                        ("Paragraphs".to_owned(), (n % 4 + 1).to_string()),
                    ],
                }),
                actions: vec![Action::copy(LONG_TEXT)],
                ..ListItem::default()
            })
            .filter(|item| matches(&item.title, query))
            .collect();
        cx.send(
            Some(View::List(ListView {
                items,
                show_detail: true,
                empty_text: Some("No entry matches".to_owned()),
            })),
            Status::Ready,
        );
    }
}

/// A standalone detail view.
struct About;

impl Provider for About {
    fn info(&self) -> CommandInfo {
        CommandInfo {
            argument_mode: ArgumentMode::None,
            ..command(
                "about",
                "About Askoala",
                "Standalone detail view",
                &["about"],
                "i",
            )
        }
    }

    fn query(&self, _query: &str, cx: &QueryContext) {
        cx.send(
            Some(View::Detail(DetailView {
                title: "Askoala".to_owned(),
                detail: Detail {
                    body: format!("{LONG_TEXT}\n\nPress Escape to return to the search."),
                    metadata: vec![
                        ("Version".to_owned(), env!("CARGO_PKG_VERSION").to_owned()),
                        ("Stage".to_owned(), "P2 UI shell".to_owned()),
                    ],
                },
                actions: vec![Action::copy(env!("CARGO_PKG_VERSION"))],
            })),
            Status::Ready,
        );
    }
}

/// Results arrive in five batches; typing cancels the stream.
struct Stream;

impl Provider for Stream {
    fn info(&self) -> CommandInfo {
        command(
            "stream",
            "Streaming",
            "Results arrive in batches",
            &["st"],
            "≈",
        )
    }

    fn query(&self, query: &str, cx: &QueryContext) {
        let mut items = Vec::new();
        for batch in 1..=5 {
            thread::sleep(Duration::from_millis(300));
            if cx.is_cancelled() {
                return;
            }
            items.extend((1..=6).map(|n| ListItem {
                id: format!("{batch}-{n}"),
                title: format!("Batch {batch} · result {n} {query}"),
                subtitle: Some(format!("arrived after {} ms", batch * 300)),
                actions: vec![Action::copy(format!("{batch}-{n}"))],
                ..ListItem::default()
            }));
            let status = if batch == 5 {
                Status::Ready
            } else {
                Status::Loading
            };
            cx.send(list(items.clone()), status);
        }
    }
}

/// Fails on every other query, so Ctrl+R alternates error and success.
#[derive(Default)]
struct Flaky {
    calls: AtomicUsize,
}

impl Provider for Flaky {
    fn info(&self) -> CommandInfo {
        command(
            "flaky",
            "Flaky Source",
            "Fails every other time; Ctrl+R retries",
            &["err"],
            "!",
        )
    }

    fn query(&self, _query: &str, cx: &QueryContext) {
        thread::sleep(Duration::from_millis(400));
        if self.calls.fetch_add(1, Ordering::Relaxed).is_multiple_of(2) {
            cx.send(
                None,
                Status::Error("Simulated data source failure".to_owned()),
            );
        } else {
            cx.send(
                list(vec![ListItem {
                    id: "ok".to_owned(),
                    title: "Recovered after refresh".to_owned(),
                    actions: vec![Action::copy("ok")],
                    ..ListItem::default()
                }]),
                Status::Ready,
            );
        }
    }
}

/// Requires an argument before it queries.
struct Echo;

impl Provider for Echo {
    fn info(&self) -> CommandInfo {
        CommandInfo {
            argument_mode: ArgumentMode::Required,
            ..command("echo", "Echo", "Type text to copy it back", &["echo"], "\"")
        }
    }

    fn query(&self, query: &str, cx: &QueryContext) {
        let item = |id: &str, title: String| ListItem {
            id: id.to_owned(),
            actions: vec![Action::copy(&title)],
            title,
            ..ListItem::default()
        };
        cx.send(
            list(vec![
                item("plain", query.to_owned()),
                item("upper", query.to_uppercase()),
                item("reversed", query.chars().rev().collect()),
            ]),
            Status::Ready,
        );
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    };

    use askoala_core::{
        provider::QueryContext,
        view::{Status, View, ViewUpdate},
    };

    use super::providers;

    fn run(id: &str, query: &str) -> Vec<ViewUpdate> {
        let provider = providers(Vec::new())
            .into_iter()
            .find(|provider| provider.info().id == id)
            .unwrap();
        let updates = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::clone(&updates);
        let cx = QueryContext::new(
            1,
            Arc::new(AtomicU64::new(1)),
            Arc::new(move |update| sink.lock().unwrap().push(update)),
        );
        provider.query(query, &cx);
        updates.lock().unwrap().clone()
    }

    fn item_count(update: &ViewUpdate) -> usize {
        match &update.view {
            Some(View::List(list)) => list.items.len(),
            _ => 0,
        }
    }

    #[test]
    fn launch_lists_apps_and_every_other_command() {
        let updates = run("launch", "");
        assert_eq!(
            item_count(&updates[0]),
            super::APPS.len() + providers(Vec::new()).len() - 1
        );
        assert_eq!(item_count(&run("launch", "fire")[0]), 1);
    }

    #[test]
    fn numbers_has_ten_thousand_items() {
        assert_eq!(item_count(&run("numbers", "")[0]), 10_000);
        assert_eq!(item_count(&run("numbers", "09999")[0]), 1);
    }

    #[test]
    fn stream_sends_batches_then_ready() {
        let updates = run("stream", "");
        assert_eq!(updates.len(), 5);
        assert!(
            updates[..4]
                .iter()
                .all(|update| update.status == Status::Loading)
        );
        assert_eq!(updates[4].status, Status::Ready);
        assert_eq!(item_count(&updates[4]), 30);
    }

    #[test]
    fn stream_stops_when_cancelled() {
        let provider = providers(Vec::new())
            .into_iter()
            .find(|provider| provider.info().id == "stream")
            .unwrap();
        let latest = Arc::new(AtomicU64::new(1));
        let sent = Arc::new(Mutex::new(0));
        let counter = Arc::clone(&sent);
        let cancel = Arc::clone(&latest);
        let cx = QueryContext::new(
            1,
            latest,
            Arc::new(move |_| {
                *counter.lock().unwrap() += 1;
                cancel.store(2, Ordering::Release);
            }),
        );
        provider.query("", &cx);
        assert_eq!(*sent.lock().unwrap(), 1);
    }

    #[test]
    fn flaky_alternates_error_and_success() {
        let provider = providers(Vec::new())
            .into_iter()
            .find(|provider| provider.info().id == "flaky")
            .unwrap();
        let statuses = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::clone(&statuses);
        let cx = QueryContext::new(
            1,
            Arc::new(AtomicU64::new(1)),
            Arc::new(move |update| sink.lock().unwrap().push(update.status)),
        );
        provider.query("", &cx);
        provider.query("", &cx);
        let statuses = statuses.lock().unwrap();
        assert!(matches!(statuses[0], Status::Error(_)));
        assert_eq!(statuses[1], Status::Ready);
    }
}
