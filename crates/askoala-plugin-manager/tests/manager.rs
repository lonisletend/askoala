//! The `plugin` command against a real plugin host and package.

use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::Path,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, AtomicUsize, Ordering},
    },
};

use askoala_core::{
    provider::{ActionOutcome, Provider, QueryContext},
    view::{ListItem, Status, View, ViewUpdate},
};
use askoala_plugin_manager::PluginManager;
use askoala_plugin_runtime::{PluginHost, RuntimeConfig, Source, store::StateStore};

fn package(dir: &Path) {
    fs::create_dir_all(dir.join("bin")).unwrap();
    fs::write(
        dir.join("plugin.toml"),
        "manifest_version = 1\nid = \"weather\"\nname = \"Weather\"\nversion = \"1.2\"\n\
         protocol = 1\nentrypoint = \"bin/run\"\ncapabilities = [\"storage\"]\n[[commands]]\nid = \"main\"\nname = \"Main\"\n",
    )
    .unwrap();
    fs::write(dir.join("bin/run"), "#!/bin/sh\n").unwrap();
    fs::set_permissions(dir.join("bin/run"), fs::Permissions::from_mode(0o755)).unwrap();
}

fn items(manager: &PluginManager, text: &str) -> Vec<ListItem> {
    let updates: Arc<Mutex<Vec<ViewUpdate>>> = Arc::default();
    let sink = Arc::clone(&updates);
    let cx = QueryContext::new(
        1,
        Arc::new(AtomicU64::new(1)),
        Arc::new(move |update| sink.lock().unwrap().push(update)),
    );
    manager.query(text, &cx);
    let updates = updates.lock().unwrap();
    let update = updates.last().unwrap();
    assert_eq!(update.status, Status::Ready);
    match &update.view {
        Some(View::List(view)) => view.items.clone(),
        other => panic!("{other:?}"),
    }
}

fn action_ids(item: &ListItem) -> Vec<&str> {
    item.actions
        .iter()
        .map(|action| action.id.as_str())
        .collect()
}

#[test]
fn installs_from_a_typed_path_then_manages_the_plugin() {
    let work = tempfile::tempdir().unwrap();
    let source = work.path().join("weather-pkg");
    package(&source);
    let config = RuntimeConfig {
        host_version: "test".to_owned(),
        data_dir: work.path().join("data"),
        config_dir: work.path().join("config"),
        secrets: std::sync::Arc::new(askoala_plugin_runtime::settings::MemorySecrets::default()),
        sandbox: askoala_plugin_runtime::SandboxConfig {
            enabled: false,
            ..Default::default()
        },
        services: None,
    };
    let host = Arc::new(PluginHost::with_roots(
        config,
        vec!["launch".to_owned()],
        StateStore::in_memory(),
        vec![(work.path().join("data/plugins"), Source::User)],
    ));
    let changes = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&changes);
    let manager = PluginManager::new(
        Arc::clone(&host),
        vec![askoala_core::provider::CommandInfo {
            id: "launch".to_owned(),
            name: "Search".to_owned(),
            ..Default::default()
        }],
        Arc::new(move || {
            counter.fetch_add(1, Ordering::SeqCst);
        }),
    );

    let listed = items(&manager, "");
    assert_eq!(listed.len(), 1, "only the built-in");
    assert_eq!(listed[0].accessories, ["Built-in"]);

    let path = source.display().to_string();
    let preview = items(&manager, &path);
    assert_eq!(preview[0].title, "Install Weather 1.2");
    assert_eq!(preview[0].subtitle.as_deref(), Some("Grants storage"));
    let missing = items(&manager, "/does/not/exist");
    assert!(missing.is_empty());

    assert_eq!(
        manager.invoke(&preview[0].id, "install"),
        ActionOutcome::ClearArguments
    );
    assert_eq!(changes.load(Ordering::SeqCst), 1);
    let after = items(&manager, "");
    assert_eq!(after[0].title, "Installed Weather 1.2", "notice first");
    assert_eq!(after[1].title, "Weather");
    assert_eq!(items(&manager, &path)[0].title, "Reinstall Weather 1.2");

    let weather = &items(&manager, "weath")[0];
    assert_eq!(weather.accessories, ["1 command", "1.2", "Enabled"]);
    assert_eq!(
        action_ids(weather),
        [
            "open:main",
            "disable",
            "restart",
            "revoke:storage",
            "copy-shortcut",
            "copy-logs",
            "uninstall",
            "purge"
        ]
    );

    manager.invoke(&weather.id, "revoke:storage");
    let weather = &items(&manager, "weather")[1];
    assert!(action_ids(weather).contains(&"grant:storage"));
    assert!(host.providers().len() == 1);

    manager.invoke(&weather.id, "disable");
    let weather = &items(&manager, "weather")[1];
    assert_eq!(weather.accessories, ["1 command", "1.2", "Disabled"]);
    assert_eq!(action_ids(weather)[0], "enable");
    assert!(host.providers().is_empty());

    manager.invoke(&weather.id, "uninstall");
    let after = items(&manager, "weather");
    assert_eq!(after.len(), 1, "only the notice remains");
    assert!(after[0].title.starts_with("Uninstalled Weather"));
    assert_eq!(changes.load(Ordering::SeqCst), 4);

    // Failures are reported, not swallowed.
    manager.invoke("plugin:weather", "enable");
    let after = items(&manager, "");
    assert_eq!(after[0].accessories, ["Failed"]);
    assert_eq!(changes.load(Ordering::SeqCst), 4);
}
