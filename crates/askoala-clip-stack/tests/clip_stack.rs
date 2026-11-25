//! The `clip-stack` command against an in-memory history and a fake paster.

use std::sync::{Arc, Mutex, atomic::AtomicU64};

use askoala_clip_stack::{ClipConfig, ClipStack, History, Limits, Paster, Recorded};
use askoala_core::{
    provider::{ActionOutcome, Provider, QueryContext},
    view::{ActionKind, ListItem, Status, View, ViewUpdate},
};

#[derive(Default)]
struct FakePaster {
    target: Option<String>,
    pasted: Mutex<Vec<String>>,
}

impl Paster for FakePaster {
    fn target(&self) -> Option<String> {
        self.target.clone()
    }

    fn paste(&self, text: &str) -> Result<bool, String> {
        self.pasted.lock().unwrap().push(text.to_owned());
        Ok(true)
    }
}

fn config() -> ClipConfig {
    ClipConfig {
        record: true,
        limits: Limits {
            max_items: 100,
            retention_secs: 3600,
            max_item_bytes: 1024,
        },
        skip_secrets: true,
        exclude_apps: vec!["org.keepassxc.KeePassXC".to_owned()],
    }
}

fn items(stack: &ClipStack, text: &str) -> (Vec<ListItem>, String) {
    let updates: Arc<Mutex<Vec<ViewUpdate>>> = Arc::default();
    let sink = Arc::clone(&updates);
    let cx = QueryContext::new(
        1,
        Arc::new(AtomicU64::new(1)),
        Arc::new(move |update| sink.lock().unwrap().push(update)),
    );
    stack.query(text, &cx);
    let updates = updates.lock().unwrap();
    let update = updates.last().unwrap();
    assert_eq!(update.status, Status::Ready);
    match &update.view {
        Some(View::List(view)) => (
            view.items.clone(),
            view.empty_text.clone().unwrap_or_default(),
        ),
        other => panic!("{other:?}"),
    }
}

fn titles(items: &[ListItem]) -> Vec<&str> {
    items.iter().map(|item| item.title.as_str()).collect()
}

#[test]
fn records_searches_pastes_and_manages_history() {
    let paster = Arc::new(FakePaster {
        target: Some("Text Editor".to_owned()),
        ..FakePaster::default()
    });
    let stack =
        ClipStack::with_history(Some(History::in_memory(config().limits).unwrap()), config())
            .with_paster(Arc::clone(&paster) as Arc<dyn Paster>);

    let (empty, hint) = items(&stack, "");
    assert!(empty.is_empty());
    assert!(
        hint.contains("GNOME extension"),
        "explains the missing backend"
    );
    stack.set_watching(true);
    assert!(items(&stack, "").1.contains("Nothing copied yet"));

    assert_eq!(
        stack.record("first line\nsecond", "org.gnome.TextEditor.desktop", false),
        Recorded::Stored
    );
    assert_eq!(stack.record("hunter2", "", true), Recorded::Secret);
    assert_eq!(
        stack.record("db password", "org.keepassxc.KeePassXC.desktop", false),
        Recorded::Excluded
    );
    assert_eq!(
        stack.record("cargo test", "org.gnome.Ptyxis.desktop", false),
        Recorded::Stored
    );

    let (all, _) = items(&stack, "");
    assert_eq!(titles(&all), ["cargo test", "first line…"]);
    assert_eq!(all[1].subtitle.as_deref(), Some("TextEditor · just now"));
    let action_ids: Vec<&str> = all[0]
        .actions
        .iter()
        .map(|action| action.id.as_str())
        .collect();
    assert_eq!(action_ids, ["paste", "copy", "delete", "pause", "clear"]);
    assert_eq!(all[0].actions[0].title, "Paste to Text Editor");
    assert!(
        matches!(&all[0].actions[1].kind, ActionKind::CopyText { text } if text == "cargo test")
    );

    assert_eq!(titles(&items(&stack, "SECOND first").0), ["first line…"]);

    assert_eq!(
        stack.invoke(&all[1].id, "paste"),
        ActionOutcome::CloseWindow
    );
    assert_eq!(*paster.pasted.lock().unwrap(), ["first line\nsecond"]);

    stack.invoke(&all[0].id, "delete");
    let (after, _) = items(&stack, "");
    assert_eq!(titles(&after), ["Deleted the entry", "first line…"]);

    stack.invoke(&after[1].id, "pause");
    assert_eq!(stack.record("ignored", "", false), Recorded::Paused);
    let (paused, _) = items(&stack, "");
    assert_eq!(paused[0].title, "Paused history");
    assert_eq!(paused[0].actions[0].id, "resume");
    stack.invoke("status", "resume");
    assert_eq!(
        titles(&items(&stack, "").0),
        ["Resumed history", "first line…"]
    );

    stack.invoke(&after[1].id, "clear");
    let (confirm, _) = items(&stack, "");
    assert_eq!(confirm[0].title, "Delete all 1 entries?");
    stack.invoke("status", "cancel-clear");
    assert_eq!(titles(&items(&stack, "").0), ["first line…"], "kept");
    stack.invoke(&after[1].id, "clear");
    stack.invoke("status", "confirm-clear");
    assert_eq!(titles(&items(&stack, "").0), ["Deleted all history"]);
}

#[test]
fn without_a_paste_target_copy_is_primary() {
    let stack =
        ClipStack::with_history(Some(History::in_memory(config().limits).unwrap()), config())
            .with_paster(Arc::new(FakePaster::default()));
    stack.record("text", "", false);
    let (all, _) = items(&stack, "");
    assert_eq!(all[0].actions[0].id, "copy");
}
