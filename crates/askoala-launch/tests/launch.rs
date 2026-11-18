//! End-to-end: fixture desktop files → index → queries, rebuilds on change,
//! and query latency at 1k/10k/50k entries.

use std::{
    collections::HashMap,
    path::Path,
    sync::{Arc, Mutex, atomic::AtomicU64},
    time::{Duration, Instant},
};

use askoala_core::{
    provider::{CommandInfo, Provider, QueryContext},
    view::{Status, View, ViewUpdate},
};
use askoala_launch::{
    LaunchConfig, LaunchProvider,
    index::{Entry, Index, Target},
};

fn desktop(dir: &Path, id: &str, body: &str) {
    std::fs::create_dir_all(dir).unwrap();
    std::fs::write(
        dir.join(format!("{id}.desktop")),
        format!("[Desktop Entry]\nType=Application\nExec={id}\n{body}\n"),
    )
    .unwrap();
}

fn query(provider: &LaunchProvider, text: &str) -> Vec<String> {
    let updates: Arc<Mutex<Vec<ViewUpdate>>> = Arc::default();
    let sink = Arc::clone(&updates);
    let cx = QueryContext::new(
        1,
        Arc::new(AtomicU64::new(1)),
        Arc::new(move |update| sink.lock().unwrap().push(update)),
    );
    provider.query(text, &cx);
    let updates = updates.lock().unwrap();
    let final_update = updates.last().expect("an update");
    assert_eq!(final_update.status, Status::Ready, "{final_update:?}");
    match &final_update.view {
        Some(View::List(list)) => list.items.iter().map(|item| item.title.clone()).collect(),
        _ => Vec::new(),
    }
}

fn wait_until(mut condition: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !condition() {
        assert!(Instant::now() < deadline, "condition not met in time");
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn finds_visible_apps_and_commands_and_follows_file_changes() {
    let root = tempfile::tempdir().unwrap();
    let apps = root.path().join("applications");
    desktop(
        &apps,
        "org.mozilla.firefox",
        "Name=Firefox\nGenericName=Web Browser",
    );
    desktop(&apps, "secret", "Name=Secret Tool\nNoDisplay=true");
    let command = CommandInfo {
        id: "clip-stack".to_owned(),
        name: "Clipboard History".to_owned(),
        aliases: vec!["clip".to_owned()],
        ..CommandInfo::default()
    };
    let provider = LaunchProvider::new(
        LaunchConfig {
            application_dirs: vec![apps.clone()],
            database: root.path().join("state.sqlite"),
            watch: true,
        },
        vec![command],
    );

    assert_eq!(query(&provider, "browser"), ["Firefox"]);
    assert_eq!(query(&provider, "clip"), ["Clipboard History"]);
    assert!(
        query(&provider, "secret").is_empty(),
        "NoDisplay entries never leak"
    );

    desktop(&apps, "org.gnome.TextEditor", "Name=Text Editor");
    wait_until(|| query(&provider, "text") == ["Text Editor"]);
    std::fs::remove_file(apps.join("org.mozilla.firefox.desktop")).unwrap();
    wait_until(|| query(&provider, "firefox").is_empty());
}

fn synthetic(count: usize) -> Index {
    const WORDS: [&str; 12] = [
        "Studio", "Editor", "Viewer", "Manager", "Player", "Terminal", "Browser", "Office",
        "Paint", "Notes", "Mail", "Chat",
    ];
    Index::new(
        (0..count)
            .map(|n| Entry {
                key: format!("app:{n}"),
                name: format!("{} {} {n}", WORDS[n % 12], WORDS[(n / 12) % 12]),
                subtitle: None,
                icon: None,
                glyph: None,
                terms: vec![format!("keyword{}", n % 97), format!("exec{n}")],
                target: Target::App(format!("/{n}.desktop").into()),
            })
            .collect(),
    )
}

/// Release-build target from docs: P95 below 50 ms at common sizes. Debug
/// builds are several times slower, so the assertion here is generous.
#[test]
fn query_latency_at_scale() {
    let budget = if cfg!(debug_assertions) { 400 } else { 50 };
    let queries = [
        "e",
        "ed",
        "edi",
        "studio",
        "term 5",
        "kw",
        "notes mail",
        "xyz",
        "",
        "chat",
    ];
    for count in [1_000, 10_000, 50_000] {
        let index = synthetic(count);
        let frecency: HashMap<String, f64> = (0..count)
            .step_by(50)
            .map(|n| (format!("app:{n}"), 1.0))
            .collect();
        let mut samples: Vec<Duration> = queries
            .iter()
            .cycle()
            .take(40)
            .map(|query| {
                let started = Instant::now();
                let results = index.search(query, &frecency);
                std::hint::black_box(results.len());
                started.elapsed()
            })
            .collect();
        samples.sort();
        let p95 = samples[samples.len() * 95 / 100];
        eprintln!(
            "{count:>6} entries: p50 {:?}, p95 {p95:?}",
            samples[samples.len() / 2]
        );
        assert!(
            p95 < Duration::from_millis(budget),
            "{count} entries: p95 {p95:?}"
        );
    }
}

#[derive(Default)]
struct RecordingActivator {
    calls: Mutex<Vec<(String, bool)>>,
}

impl askoala_launch::AppActivator for RecordingActivator {
    fn activate(&self, desktop_id: &str, new_window: bool) -> Result<bool, String> {
        self.calls
            .lock()
            .unwrap()
            .push((desktop_id.to_owned(), new_window));
        Ok(true)
    }
}

#[test]
fn open_and_new_window_go_through_the_shell_activator() {
    use askoala_core::provider::ActionOutcome;

    let root = tempfile::tempdir().unwrap();
    let apps = root.path().join("applications");
    desktop(&apps, "org.gnome.Ptyxis", "Name=Terminal");
    let activator = Arc::new(RecordingActivator::default());
    let provider = LaunchProvider::new(
        LaunchConfig {
            application_dirs: vec![apps],
            database: root.path().join("state.sqlite"),
            watch: false,
        },
        Vec::new(),
    )
    .with_activator(Arc::clone(&activator) as Arc<dyn askoala_launch::AppActivator>);
    assert_eq!(query(&provider, "term"), ["Terminal"]);

    let key = "app:org.gnome.Ptyxis.desktop";
    assert_eq!(provider.invoke(key, "open"), ActionOutcome::CloseWindow);
    assert_eq!(
        provider.invoke(key, "new-window"),
        ActionOutcome::CloseWindow
    );
    assert_eq!(provider.invoke(key, "copy"), ActionOutcome::KeepOpen);
    assert_eq!(
        *activator.calls.lock().unwrap(),
        [
            ("org.gnome.Ptyxis.desktop".to_owned(), false),
            ("org.gnome.Ptyxis.desktop".to_owned(), true)
        ]
    );
    // Opening counts as use, so the app now leads the empty query.
    assert_eq!(query(&provider, "")[0], "Terminal");
}

#[test]
fn replaced_commands_show_up_without_a_file_change() {
    let root = tempfile::tempdir().unwrap();
    let command = |id: &str, name: &str| CommandInfo {
        id: id.to_owned(),
        name: name.to_owned(),
        ..CommandInfo::default()
    };
    let provider = LaunchProvider::new(
        LaunchConfig {
            application_dirs: vec![root.path().join("applications")],
            database: root.path().join("state.sqlite"),
            watch: false,
        },
        vec![command("hello", "Hello")],
    );
    assert_eq!(query(&provider, "hello"), ["Hello"]);
    provider.set_commands(vec![command("weather", "Weather")]);
    wait_until(|| query(&provider, "weather") == ["Weather"]);
    assert!(query(&provider, "hello").is_empty());
}
