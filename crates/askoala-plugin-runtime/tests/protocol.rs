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
use askoala_plugin_runtime::{ExternalCommand, ExternalPlugin, RuntimeConfig};
use askoala_protocol::manifest::Manifest;
use tempfile::TempDir;

/// Tests talk to the plugin through its only command.
fn first_command(plugin: ExternalPlugin) -> ExternalCommand {
    Arc::new(plugin).commands().remove(0)
}

struct Fixture {
    dir: TempDir,
    plugin: ExternalCommand,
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
         entrypoint = \"bin/mock\"\ncapabilities = [{capabilities}]\n[[commands]]\nid = \"main\"\nname = \"Main\"\n"
    ))
    .unwrap();
    let config = RuntimeConfig {
        host_version: "test".to_owned(),
        data_dir: dir.path().join("data"),
        config_dir: dir.path().join("config"),
        secrets: std::sync::Arc::new(askoala_plugin_runtime::settings::MemorySecrets::default()),
        sandbox: askoala_plugin_runtime::SandboxConfig {
            enabled: false,
            ..Default::default()
        },
        services: None,
    };
    Fixture {
        plugin: first_command(ExternalPlugin::new(
            dir.path().to_owned(),
            manifest,
            &granted
                .iter()
                .map(|&capability| capability.to_owned())
                .collect::<Vec<_>>(),
            &config,
        )),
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
    let pid = fx.plugin.plugin().pid().unwrap();
    fx.query(2, "again");
    assert_eq!(titles(&fx.wait(2)), ["echo again"]);
    assert_eq!(
        fx.plugin.plugin().pid(),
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
    let health = fx.plugin.plugin().health();
    assert_eq!(health.recent_crashes, 1);
    assert!(health.errors[0].1.contains("exited"), "{health:?}");

    fx.plugin.plugin().restart();
    assert_eq!(fx.plugin.plugin().health().recent_crashes, 0);
    let started = Instant::now();
    fx.query(2, "x");
    assert!(error(&fx.wait(2)).contains("exited"));
    assert!(started.elapsed() < Duration::from_millis(900), "no backoff");

    fx.plugin.plugin().retire();
    fx.query(3, "x");
    assert!(error(&fx.wait(3)).contains("disabled or removed"));
    assert_eq!(fx.plugin.plugin().pid(), None);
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
    assert_eq!(fx.plugin.plugin().pid(), None);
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
    assert!(fx.plugin.plugin().pid().is_some());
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

/// A plugin directory holding a copy of the mock, so it is visible inside
/// the sandbox, which hides the build directory.
fn sandboxed(declared: &[&str]) -> Fixture {
    sandboxed_with(
        "probe",
        declared,
        askoala_plugin_runtime::SandboxConfig::default(),
    )
}

fn sandboxed_with(
    mode: &str,
    declared: &[&str],
    sandbox: askoala_plugin_runtime::SandboxConfig,
) -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("bin")).unwrap();
    std::fs::copy(
        env!("CARGO_BIN_EXE_askoala-mock-plugin"),
        dir.path().join("bin/mock-bin"),
    )
    .unwrap();
    let script = dir.path().join("bin/mock");
    std::fs::write(&script, format!("#!/bin/sh\nexec ./bin/mock-bin {mode}\n")).unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    let capabilities = declared
        .iter()
        .map(|capability| format!("{capability:?}"))
        .collect::<Vec<_>>()
        .join(", ");
    let manifest = Manifest::parse(&format!(
        "manifest_version = 1\nid = \"mock\"\nname = \"Mock\"\nversion = \"1\"\nprotocol = 1\n\
         entrypoint = \"bin/mock\"\ncapabilities = [{capabilities}]\n[[commands]]\nid = \"main\"\nname = \"Main\"\n"
    ))
    .unwrap();
    let config = RuntimeConfig {
        host_version: "test".to_owned(),
        data_dir: dir.path().join("data"),
        config_dir: dir.path().join("config"),
        secrets: std::sync::Arc::new(askoala_plugin_runtime::settings::MemorySecrets::default()),
        sandbox,
        services: None,
    };
    let granted: Vec<String> = declared
        .iter()
        .map(|&capability| capability.to_owned())
        .collect();
    Fixture {
        plugin: first_command(ExternalPlugin::new(
            dir.path().to_owned(),
            manifest,
            &granted,
            &config,
        )),
        dir,
        latest: Arc::new(AtomicU64::new(0)),
        updates: Arc::default(),
    }
}

fn sandbox_usable() -> bool {
    let usable =
        askoala_plugin_runtime::sandbox::state(&askoala_plugin_runtime::SandboxConfig::default())
            == askoala_plugin_runtime::SandboxState::Isolated;
    if !usable {
        eprintln!("skipping: bubblewrap is unusable here");
    }
    usable
}

#[test]
fn sandbox_hides_home_and_network_unless_granted() {
    if !sandbox_usable() {
        return;
    }
    let home = std::env::var("HOME").unwrap();
    let secret = Path::new(&home).join(".bashrc");
    let fx = sandboxed(&[]);
    fx.query(1, secret.to_str().unwrap());
    let probe = titles(&fx.wait(1));
    assert_eq!(probe[0], "read NotFound", "{probe:?}");
    assert_eq!(probe[1], "net lo", "{probe:?}");
    assert_eq!(probe[2], "home /tmp", "{probe:?}");

    // Its own files stay readable.
    let own = fx.dir.path().join("plugin.toml");
    std::fs::write(&own, "x").unwrap();
    fx.query(2, own.canonicalize().unwrap().to_str().unwrap());
    assert_eq!(titles(&fx.wait(2))[0], "read ok");

    let networked = sandboxed(&["network"]);
    networked.query(1, "/nonexistent");
    let titles = titles(&networked.wait(1));
    assert_ne!(
        titles[1], "net lo",
        "network capability shares the host network"
    );
}

/// Triggers a real cgroup OOM kill, which the kernel logs; run on demand
/// with `cargo test -- --ignored memory_limit`.
#[test]
#[ignore = "triggers a kernel OOM kill in the user session"]
fn memory_limit_stops_a_runaway_plugin() {
    if !sandbox_usable() {
        return;
    }
    let fx = sandboxed_with(
        "hog",
        &[],
        askoala_plugin_runtime::SandboxConfig {
            memory_max: "64M".to_owned(),
            ..Default::default()
        },
    );
    fx.query(1, "x");
    assert!(error(&fx.wait(1)).contains("exited"));
    assert_eq!(
        fx.plugin.plugin().health().recent_crashes,
        1,
        "counts as a crash"
    );
}

/// `--die-with-parent` follows the forking *thread*; the daemon queries
/// from short-lived threads, which must not take the plugin down.
#[test]
fn sandboxed_plugin_outlives_the_thread_that_started_it() {
    if !sandbox_usable() {
        return;
    }
    let fx = Arc::new(sandboxed(&[]));
    let starter = Arc::clone(&fx);
    std::thread::spawn(move || starter.query(1, "/nonexistent"))
        .join()
        .unwrap();
    fx.wait(1);
    std::thread::sleep(Duration::from_millis(300));
    assert!(fx.plugin.plugin().pid().is_some(), "still running");
    fx.query(2, "/nonexistent");
    fx.wait(2);
    assert_eq!(fx.plugin.plugin().health().recent_crashes, 0);
}

#[test]
fn forms_are_submitted_to_the_plugin_with_field_errors() {
    use askoala_core::view::{FieldValue, FormValues};
    let fx = fixture("normal", &[]);
    let empty: FormValues = [("name".to_owned(), FieldValue::Text(String::new()))].into();
    let rejected = fx.plugin.submit("rename", &empty);
    assert_eq!(rejected.errors["name"], "rename needs a name");
    assert_eq!(rejected.outcome, ActionOutcome::KeepOpen);
    let named: FormValues = [("name".to_owned(), FieldValue::Text("x".to_owned()))].into();
    let accepted = fx.plugin.submit("rename", &named);
    assert!(accepted.errors.is_empty());
    assert_eq!(accepted.outcome, ActionOutcome::Refresh);
}

fn settings_fixture(mode: &str) -> Fixture {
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
    let manifest = Manifest::parse(
        "manifest_version = 1\nid = \"mock\"\nname = \"Mock\"\nversion = \"1\"\nprotocol = 1\n\
         entrypoint = \"bin/mock\"\n[[commands]]\nid = \"main\"\nname = \"Main\"\n[[settings]]\nid = \"token\"\ntitle = \"Token\"\ntype = \"secret\"\nrequired = true\n",
    )
    .unwrap();
    let config = RuntimeConfig {
        host_version: "test".to_owned(),
        data_dir: dir.path().join("data"),
        config_dir: dir.path().join("config"),
        secrets: Arc::new(askoala_plugin_runtime::settings::MemorySecrets::default()),
        sandbox: askoala_plugin_runtime::SandboxConfig {
            enabled: false,
            ..Default::default()
        },
        services: None,
    };
    Fixture {
        plugin: first_command(ExternalPlugin::new(
            dir.path().to_owned(),
            manifest,
            &[],
            &config,
        )),
        dir,
        latest: Arc::new(AtomicU64::new(0)),
        updates: Arc::default(),
    }
}

fn token(value: &str) -> askoala_core::view::FormValues {
    [(
        "token".to_owned(),
        askoala_core::view::FieldValue::Text(value.to_owned()),
    )]
    .into()
}

#[test]
fn required_settings_gate_queries_then_update_live_or_by_restart() {
    for (mode, live) in [("live_settings", true), ("settings", false)] {
        let fx = settings_fixture(mode);
        fx.query(1, "");
        let setup = fx.wait(1);
        assert_eq!(titles(&setup), ["Set up Mock"], "{mode}");
        assert_eq!(fx.plugin.plugin().pid(), None, "not started before setup");

        assert!(
            fx.plugin
                .submit("askoala:settings", &token(""))
                .errors
                .contains_key("token")
        );
        assert!(
            fx.plugin
                .submit("askoala:settings", &token("one"))
                .errors
                .is_empty()
        );
        fx.query(2, "");
        let first = titles(&fx.wait(2));
        assert!(first[0].starts_with("token one"), "{first:?}");
        let pid = fx.plugin.plugin().pid();
        match &fx.wait(2).view {
            Some(View::List(list)) => {
                assert_eq!(list.items[0].actions.last().unwrap().id, "askoala:settings");
            }
            other => panic!("{other:?}"),
        }

        fx.plugin.submit("askoala:settings", &token("two"));
        std::thread::sleep(Duration::from_millis(100));
        fx.query(3, "");
        let second = titles(&fx.wait(3));
        assert!(second[0].starts_with("token two"), "{mode}: {second:?}");
        assert_eq!(
            fx.plugin.plugin().pid() == pid,
            live,
            "{mode}: live keeps the process"
        );
    }
}

#[test]
fn commands_share_one_process_and_tell_the_plugin_which_was_asked() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("bin")).unwrap();
    let script = dir.path().join("bin/mock");
    std::fs::write(
        &script,
        format!(
            "#!/bin/sh\nexec '{}' commands\n",
            env!("CARGO_BIN_EXE_askoala-mock-plugin")
        ),
    )
    .unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    let manifest = Manifest::parse(
        "manifest_version = 1\nid = \"llm\"\nname = \"LLM\"\nversion = \"1\"\nprotocol = 1\n\
         entrypoint = \"bin/mock\"\nicon = \"L\"\n\
         [[commands]]\nid = \"ask\"\nname = \"Ask AI\"\naliases = [\"ai\"]\n\
         [[commands]]\nid = \"translate\"\nname = \"Translate\"\nargument_mode = \"required\"\nicon = \"T\"\n",
    )
    .unwrap();
    let config = RuntimeConfig {
        host_version: "test".to_owned(),
        data_dir: dir.path().join("data"),
        config_dir: dir.path().join("config"),
        secrets: Arc::new(askoala_plugin_runtime::settings::MemorySecrets::default()),
        sandbox: askoala_plugin_runtime::SandboxConfig {
            enabled: false,
            ..Default::default()
        },
        services: None,
    };
    let plugin = Arc::new(ExternalPlugin::new(
        dir.path().to_owned(),
        manifest,
        &[],
        &config,
    ));
    let commands = plugin.commands();
    let infos: Vec<_> = commands.iter().map(Provider::info).collect();
    assert_eq!(infos[0].id, "llm.ask");
    assert_eq!(infos[0].aliases, ["ai"]);
    assert_eq!(infos[1].id, "llm.translate");
    assert_eq!(
        infos[1].argument_mode,
        askoala_core::provider::ArgumentMode::Required
    );
    assert_eq!(
        infos[0].icon,
        Some(askoala_core::view::Icon::Glyph("L".to_owned())),
        "plugin icon"
    );
    assert_eq!(
        infos[1].icon,
        Some(askoala_core::view::Icon::Glyph("T".to_owned())),
        "own icon"
    );

    let mut answers = Vec::new();
    for (index, command) in commands.iter().enumerate() {
        let fx = Fixture {
            plugin: plugin.commands().remove(index),
            dir: tempfile::tempdir().unwrap(),
            latest: Arc::new(AtomicU64::new(0)),
            updates: Arc::default(),
        };
        let _ = command;
        fx.query(1, "hi");
        answers.push(titles(&fx.wait(1))[0].clone());
    }
    assert!(answers[0].starts_with("ask hi pid "), "{answers:?}");
    assert!(answers[1].starts_with("translate hi pid "), "{answers:?}");
    let pid = |answer: &str| answer.rsplit(' ').next().unwrap().to_owned();
    assert_eq!(
        pid(&answers[0]),
        pid(&answers[1]),
        "one process for both commands"
    );
}

#[test]
fn form_submit_passes_inline_notice_through() {
    let fx = fixture("echo", &[]);
    let values = [(
        "name".to_owned(),
        askoala_core::view::FieldValue::Text("alice".to_owned()),
    )]
    .into();
    let outcome = fx.plugin.submit("test-notice", &values);
    assert!(outcome.errors.is_empty());
    assert_eq!(outcome.notice.as_deref(), Some("Verified alice"));
    assert_eq!(outcome.outcome, ActionOutcome::KeepOpen);
}

#[test]
fn host_services_enforces_grants_and_serves_ai_and_clipboard() {
    #[derive(Debug)]
    struct StubServices;

    impl askoala_plugin_runtime::HostServices for StubServices {
        fn call(
            &self,
            capability: &str,
            method: &str,
            params: &serde_json::Value,
        ) -> Result<serde_json::Value, askoala_protocol::message::RpcError> {
            match (capability, method) {
                ("ai", "complete") => Ok(serde_json::json!({
                    "text": format!("echo:{}", params["messages"][0]["content"].as_str().unwrap_or("")),
                })),
                ("clipboard", "paste_target") => Ok(serde_json::json!({"target": "Terminal"})),
                _ => Err(askoala_protocol::message::RpcError::new(
                    askoala_protocol::message::error_code::METHOD_NOT_FOUND,
                    "unknown",
                )),
            }
        }
    }

    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("bin")).unwrap();
    let script = dir.path().join("bin/mock");
    std::fs::write(
        &script,
        format!(
            "#!/bin/sh\nexec '{}' ai_service\n",
            env!("CARGO_BIN_EXE_askoala-mock-plugin")
        ),
    )
    .unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    let manifest = Manifest::parse(
        "manifest_version = 1\nid = \"mock\"\nname = \"Mock\"\nversion = \"1\"\nprotocol = 1\n\
         entrypoint = \"bin/mock\"\ncapabilities = [\"ai\", \"clipboard\"]\n\
         [[commands]]\nid = \"main\"\nname = \"Main\"\n",
    )
    .unwrap();
    let config = RuntimeConfig {
        host_version: "test".to_owned(),
        data_dir: dir.path().join("data"),
        config_dir: dir.path().join("config"),
        secrets: Arc::new(askoala_plugin_runtime::settings::MemorySecrets::default()),
        sandbox: askoala_plugin_runtime::SandboxConfig {
            enabled: false,
            ..Default::default()
        },
        services: Some(Arc::new(StubServices)),
    };
    // Grant only "ai", deny "clipboard".
    let fx = Fixture {
        plugin: first_command(ExternalPlugin::new(
            dir.path().to_owned(),
            manifest,
            &["ai".to_owned()],
            &config,
        )),
        dir,
        latest: Arc::new(AtomicU64::new(0)),
        updates: Arc::default(),
    };
    fx.query(1, "hello");
    let results = titles(&fx.wait(1));
    assert_eq!(results[0], "ok {\"text\":\"echo:hello\"}");
    assert_eq!(results[1], "error -32001");
}
