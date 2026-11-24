//! Quicklinks through its own command and through the launch root search.

use std::sync::{Arc, Mutex, atomic::AtomicU64};

use askoala_core::{
    provider::{ActionOutcome, Provider, QueryContext},
    view::{ActionKind, FieldValue, FormValues, ListItem, Status, View, ViewUpdate},
};
use askoala_launch::{LaunchConfig, LaunchProvider};
use askoala_quicklinks::{QuickLinks, UriOpener};

#[derive(Default)]
struct Recorder(Mutex<Vec<String>>);

impl UriOpener for Recorder {
    fn open(&self, uri: &str) -> Result<(), String> {
        self.0.lock().unwrap().push(uri.to_owned());
        Ok(())
    }
}

fn items(provider: &dyn Provider, text: &str) -> Vec<ListItem> {
    let updates: Arc<Mutex<Vec<ViewUpdate>>> = Arc::default();
    let sink = Arc::clone(&updates);
    let cx = QueryContext::new(
        1,
        Arc::new(AtomicU64::new(1)),
        Arc::new(move |update| sink.lock().unwrap().push(update)),
    );
    provider.query(text, &cx);
    let updates = updates.lock().unwrap();
    let update = updates.last().unwrap();
    assert_eq!(update.status, Status::Ready, "{update:?}");
    match &update.view {
        Some(View::List(view)) => view.items.clone(),
        other => panic!("{other:?}"),
    }
}

fn values(pairs: &[(&str, &str)]) -> FormValues {
    pairs
        .iter()
        .map(|(key, value)| ((*key).to_owned(), FieldValue::Text((*value).to_owned())))
        .collect()
}

fn form_id(item: &ListItem, action: &str) -> String {
    match &item
        .actions
        .iter()
        .find(|candidate| candidate.id == action)
        .unwrap()
        .kind
    {
        ActionKind::Form { form } => form.id.clone(),
        other => panic!("{other:?}"),
    }
}

#[test]
fn create_edit_open_and_delete_through_forms() {
    let dir = tempfile::tempdir().unwrap();
    let opener = Arc::new(Recorder::default());
    let links = Arc::new(QuickLinks::new(
        dir.path().join("quicklinks.toml"),
        Arc::clone(&opener) as Arc<dyn UriOpener>,
    ));
    let listed = items(links.as_ref(), "");
    assert_eq!(listed[0].title, "Create Quicklink");
    let create = form_id(&listed[0], "create");

    let rejected = links.submit(
        &create,
        &values(&[("name", "Bad"), ("url", "javascript:x")]),
    );
    assert!(rejected.errors.contains_key("url"));
    let rejected = links.submit(
        &create,
        &values(&[
            ("name", "Bad"),
            ("keyword", "G H"),
            ("url", "https://x.org"),
        ]),
    );
    assert!(rejected.errors.contains_key("keyword"));

    let created = links.submit(
        &create,
        &values(&[
            ("name", "GitHub Search"),
            ("keyword", "gh"),
            ("url", "https://github.com/search?q={query}"),
        ]),
    );
    assert_eq!(created.outcome, ActionOutcome::Refresh);
    assert!(created.errors.is_empty());
    let listed = items(links.as_ref(), "");
    assert_eq!(listed[0].title, "Created “GitHub Search”");
    let github = listed
        .iter()
        .find(|item| item.title == "GitHub Search")
        .unwrap();
    assert_eq!(github.accessories, ["gh"]);

    let edit = form_id(github, "edit");
    links.submit(
        &edit,
        &values(&[
            ("name", "GitHub"),
            ("keyword", "gh"),
            ("url", "https://github.com/search?q={query}"),
        ]),
    );
    assert_eq!(links.links().len(), 1, "edited in place");
    assert_eq!(links.links()[0].name, "GitHub");

    assert_eq!(links.invoke(&github.id, "open"), ActionOutcome::CloseWindow);
    assert_eq!(*opener.0.lock().unwrap(), ["https://github.com/search?q="]);

    let delete = form_id(github, "delete");
    assert!(links.submit(&delete, &FormValues::new()).errors.is_empty());
    assert!(links.links().is_empty());
}

#[test]
fn links_appear_in_the_root_search_with_arguments_and_hand_edits() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("quicklinks.toml");
    std::fs::write(
        &path,
        "[[link]]\nname = \"Rust Docs\"\nkeyword = \"docs\"\nurl = \"https://docs.rs/{query}\"\n",
    )
    .unwrap();
    let opener = Arc::new(Recorder::default());
    let links = Arc::new(QuickLinks::new(
        path.clone(),
        Arc::clone(&opener) as Arc<dyn UriOpener>,
    ));
    let launch = LaunchProvider::new(
        LaunchConfig {
            application_dirs: vec![dir.path().join("applications")],
            database: dir.path().join("state.sqlite"),
            watch: false,
        },
        Vec::new(),
    )
    .with_source(Arc::clone(&links) as Arc<dyn askoala_launch::RootSource>);

    let found = items(&launch, "rust");
    assert_eq!(found[0].title, "Rust Docs");
    assert_eq!(found[0].accessories, ["Quicklink"]);
    assert_eq!(
        items(&launch, "docs")[0].title,
        "Rust Docs",
        "keyword matches"
    );

    let argument = items(&launch, "docs serde json");
    assert_eq!(argument[0].title, "Rust Docs: serde json");
    assert_eq!(
        launch.invoke(&argument[0].id, "open"),
        ActionOutcome::CloseWindow
    );
    assert_eq!(*opener.0.lock().unwrap(), ["https://docs.rs/serde%20json"]);

    // Forms opened from the root search are submitted through launch.
    let edit = form_id(&found[0], "edit");
    let saved = launch.submit(
        &edit,
        &values(&[
            ("name", "Docs.rs"),
            ("keyword", "docs"),
            ("url", "https://docs.rs/{query}"),
        ]),
    );
    assert!(saved.errors.is_empty(), "{saved:?}");
    assert_eq!(items(&launch, "docs.rs")[0].title, "Docs.rs");

    // A hand edit shows up without restarting; mtime granularity needs a pause.
    std::thread::sleep(std::time::Duration::from_millis(20));
    std::fs::write(
        &path,
        "[[link]]\nname = \"Crates\"\nurl = \"https://crates.io\"\n",
    )
    .unwrap();
    assert_eq!(items(&launch, "crates")[0].title, "Crates");
    assert!(items(&launch, "docs.rs").is_empty());
}
