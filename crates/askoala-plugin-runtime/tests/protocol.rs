//! Protocol conformance tests against `askoala-mock-plugin`.

use std::{
    os::unix::fs::PermissionsExt,
    path::Path,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use askoala_core::{
    provider::{ActionOutcome, Provider, QueryContext},
    view::{Status, View, ViewUpdate},
};
use askoala_plugin_runtime::{ExternalPlugin, RuntimeConfig};
use askoala_protocol::manifest::Manifest;
use tempfile::TempDir;

struct Fixture {
    dir: TempDir,
    plugin: ExternalPlugin,
    latest: Arc<AtomicU64>,
    updates: Arc<Mutex<Vec<ViewUpdate>>>,
}

/// A plugin directory whose entrypoint runs the mock in `mode`.
fn fixture(mode: &str, capabilities: &[&str]) -> Fixture {
    fixture_with_grants(mode, capabilities, capabilities)
}

/// `declared` goes into the manifest; `granted` is what the user allowed.
fn fixture_with_grants(mode: &str, declared: &[&str], granted: &[&str]) -> Fixture {
    let capabilities = declared;
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("bin")).unwrap();
    let script = dir.path().join("bin/mock");
    std::fs::write(
        &script,
        format!(
            "#!/bin/sh\nexec '{}' {mode}\n",
            env!("CARGO_BIN_EXE_askoala-mock-plugin")
        ),
    )
    .unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    let capabilities = capabilities
        .iter()
        .map(|capability| format!("{capability:?}"))
        .collect::<Vec<_>>()
        .join(", ");
    let manifest = Manifest::parse(&format!(
        "manifest_version = 1\nid = \"mock\"\nname = \"Mock\"\nversion = \"1\"\nprotocol = 1\n\
         entrypoint = \"bin/mock\"\ncapabilities = [{capabilities}]\n"
    ))
    .unwrap();
    let config = RuntimeConfig {
        host_version: "test".to_owned(),
        data_dir: dir.path().join("data"),
    };
    Fixture {
        plugin: ExternalPlugin::new(
            dir.path().to_owned(),
            manifest,
            &granted
                .iter()
                .map(|&capability| capability.to_owned())
                .collect::<Vec<_>>(),
            &config,
        ),
        dir,
        latest: Arc::new(AtomicU64::new(0)),
        updates: Arc::default(),
    }
}

impl Fixture {
    fn query(&self, id: u64, text: &str) {
        self.latest.store(id, Ordering::Release);
        let updates = Arc::clone(&self.updates);
        let cx = QueryContext::new(
            id,
            Arc::clone(&self.latest),
            Arc::new(move |update| updates.lock().unwrap().push(update)),
        );
        self.plugin.query(text, &cx);
    }

    /// Waits until a final (non-loading) update arrives for `id`.
    fn wait(&self, id: u64) -> ViewUpdate {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            if let Some(update) = self
                .updates
                .lock()
                .unwrap()
                .iter()
                .find(|update| update.query_id == id && update.status != Status::Loading)
            {
                return update.clone();
            }
            assert!(Instant::now() < deadline, "no final update for query {id}");
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

fn titles(update: &ViewUpdate) -> Vec<String> {
    match &update.view {
        Some(View::List(list)) => list.items.iter().map(|item| item.title.clone()).collect(),
        _ => Vec::new(),
    }
}

fn error(update: &ViewUpdate) -> String {
    match &update.status {
        Status::Error(message) => message.clone(),
        other => panic!("expected an error, got {other:?}"),
    }
}

#[test]
fn renders_query_results_and_stays_running() {
    let fx = fixture("normal", &[]);
    fx.query(1, "hello");
    assert_eq!(titles(&fx.wait(1)), ["echo hello"]);
    let pid = fx.plugin.pid().unwrap();
    fx.query(2, "again");
    assert_eq!(titles(&fx.wait(2)), ["echo again"]);
    assert_eq!(
        fx.plugin.pid(),
        Some(pid),
        "one process serves many queries"
    );
}

#[test]
fn late_answers_to_old_queries_are_dropped() {
    let fx = fixture("delay_odd", &[]);
    fx.query(1, "slow");
    fx.query(2, "fast");
    assert_eq!(titles(&fx.wait(2)), ["answer 2"]);
    std::thread::sleep(Duration::from_millis(500));
    assert!(
        fx.updates
            .lock()
            .unwrap()
            .iter()
            .all(|update| update.query_id != 1),
        "query 1 answered after query 2 started and must be ignored"
    );
}

#[test]
fn capability_broker_allows_declared_and_denies_others() {
    let fx = fixture("host_calls", &["storage"]);
    fx.query(1, "value");
    assert_eq!(
        titles(&fx.wait(1)),
        ["ok null", "ok \"value\"", "error -32001"]
    );
}

#[test]
fn undeclared_storage_is_denied() {
    let fx = fixture("host_calls", &[]);
    fx.query(1, "value");
    assert_eq!(
        titles(&fx.wait(1)),
        ["error -32001", "error -32001", "error -32001"]
    );
}

#[test]
fn declared_but_revoked_storage_is_denied() {
    let fx = fixture_with_grants("host_calls", &["storage"], &[]);
    fx.query(1, "value");
    assert_eq!(
        titles(&fx.wait(1)),
        ["error -32001", "error -32001", "error -32001"]
    );
}

#[test]
fn restart_skips_backoff_and_retire_stops_for_good() {
    let fx = fixture("crash_on_query", &[]);
    fx.query(1, "x");
    assert!(error(&fx.wait(1)).contains("exited"));
    let health = fx.plugin.health();
    assert_eq!(health.recent_crashes, 1);
    assert!(health.errors[0].1.contains("exited"), "{health:?}");

    fx.plugin.restart();
    assert_eq!(fx.plugin.health().recent_crashes, 0);
    let started = Instant::now();
    fx.query(2, "x");
    assert!(error(&fx.wait(2)).contains("exited"));
    assert!(started.elapsed() < Duration::from_millis(900), "no backoff");

    fx.plugin.retire();
    fx.query(3, "x");
    assert!(error(&fx.wait(3)).contains("disabled or removed"));
    assert_eq!(fx.plugin.pid(), None);
}

#[test]
fn crash_reports_error_then_restarts_after_backoff() {
    let fx = fixture("crash_on_query", &[]);
    fx.query(1, "x");
    assert!(error(&fx.wait(1)).contains("exited"));
    let started = Instant::now();
    fx.query(2, "x");
    assert!(error(&fx.wait(2)).contains("exited"));
    assert!(
        started.elapsed() >= Duration::from_millis(900),
        "restart waits for backoff"
    );
}

#[test]
fn repeated_crashes_open_the_circuit_breaker() {
    let fx = fixture("crash_on_start", &[]);
    let mut last = String::new();
    for id in 1..=6 {
        fx.query(id, "x");
        last = error(&fx.wait(id));
    }
    assert!(last.contains("disabled"), "{last}");
}

#[test]
fn invalid_json_ends_the_plugin() {
    let fx = fixture("invalid_json", &[]);
    fx.query(1, "x");
    assert!(error(&fx.wait(1)).contains("invalid JSON-RPC"));
    assert_eq!(fx.plugin.pid(), None);
}

#[test]
fn oversized_frame_ends_the_plugin() {
    let fx = fixture("oversized_frame", &[]);
    fx.query(1, "x");
    assert!(error(&fx.wait(1)).contains("exceeds"));
}

#[test]
fn oversized_view_is_shown_as_error_but_plugin_survives() {
    let fx = fixture("too_many_items", &[]);
    fx.query(1, "x");
    assert!(error(&fx.wait(1)).contains("oversized view"));
    assert!(fx.plugin.pid().is_some());
}

#[test]
fn incompatible_protocol_version_is_refused() {
    let fx = fixture("bad_protocol", &[]);
    fx.query(1, "x");
    assert!(error(&fx.wait(1)).contains("protocol 99"));
}

#[test]
fn initialize_timeout_is_reported() {
    let fx = fixture("slow_init", &[]);
    let started = Instant::now();
    fx.query(1, "x");
    assert!(error(&fx.wait(1)).contains("did not answer initialize"));
    assert!(started.elapsed() < Duration::from_secs(8));
}

#[test]
fn invoke_maps_outcomes_and_times_out() {
    let fx = fixture("normal", &[]);
    assert_eq!(fx.plugin.invoke("a", "b"), ActionOutcome::Refresh);
    let slow = fixture("slow_invoke", &[]);
    let started = Instant::now();
    assert_eq!(slow.plugin.invoke("a", "b"), ActionOutcome::KeepOpen);
    assert!(started.elapsed() < Duration::from_secs(8));
}

#[test]
fn missing_executable_reports_start_failure() {
    let fx = fixture("normal", &[]);
    std::fs::remove_file(Path::new(fx.dir.path()).join("bin/mock")).unwrap();
    fx.query(1, "x");
    assert!(error(&fx.wait(1)).contains("failed to start"));
}
