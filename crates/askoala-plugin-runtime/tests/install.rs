//! Installing, upgrading and removing plugin packages, and the plugin host
//! state built on top.

use std::{
    fs,
    io::Write,
    os::unix::fs::{PermissionsExt, symlink},
    path::{Path, PathBuf},
};

use askoala_plugin_runtime::{
    PluginHost, RuntimeConfig, Source,
    install::{self, InstallError},
    store::StateStore,
};

fn manifest(id: &str, version: &str, capabilities: &str) -> String {
    format!(
        "manifest_version = 1\nid = \"{id}\"\nname = \"{id}\"\nversion = \"{version}\"\n\
         protocol = 1\nentrypoint = \"bin/run\"\ncapabilities = [{capabilities}]\n[[commands]]\nid = \"main\"\nname = \"Main\"\n"
    )
}

/// A plugin directory ready to install.
fn package(dir: &Path, id: &str, version: &str) -> PathBuf {
    let root = dir.join(format!("{id}-{version}"));
    fs::create_dir_all(root.join("bin")).unwrap();
    fs::write(
        root.join("plugin.toml"),
        manifest(id, version, "\"storage\""),
    )
    .unwrap();
    fs::write(root.join("bin/run"), "#!/bin/sh\n").unwrap();
    fs::set_permissions(root.join("bin/run"), fs::Permissions::from_mode(0o4755)).unwrap();
    root
}

/// A `.tar.gz` holding `entries` under a top-level directory.
fn archive(dir: &Path, name: &str, entries: &[(&str, &[u8], u32)]) -> PathBuf {
    let path = dir.join(name);
    let file = fs::File::create(&path).unwrap();
    let mut builder = tar::Builder::new(flate2::write::GzEncoder::new(
        file,
        flate2::Compression::fast(),
    ));
    for (entry, data, mode) in entries {
        let mut header = tar::Header::new_gnu();
        header.set_path(entry).unwrap();
        header.set_size(data.len() as u64);
        header.set_mode(*mode);
        header.set_cksum();
        builder.append(&header, *data).unwrap();
    }
    builder
        .into_inner()
        .unwrap()
        .finish()
        .unwrap()
        .flush()
        .unwrap();
    path
}

/// An archive with one raw header, bypassing the tar crate's path checks.
fn raw_archive(dir: &Path, name: &str, path: &[u8], kind: tar::EntryType, link: &[u8]) -> PathBuf {
    let file_path = dir.join(name);
    let file = fs::File::create(&file_path).unwrap();
    let mut builder = tar::Builder::new(flate2::write::GzEncoder::new(
        file,
        flate2::Compression::fast(),
    ));
    let mut header = tar::Header::new_old();
    header.as_old_mut().name[..path.len()].copy_from_slice(path);
    header.as_old_mut().linkname[..link.len()].copy_from_slice(link);
    header.set_entry_type(kind);
    header.set_size(0);
    header.set_mode(0o644);
    header.set_cksum();
    builder.append(&header, &[][..]).unwrap();
    builder
        .into_inner()
        .unwrap()
        .finish()
        .unwrap()
        .flush()
        .unwrap();
    file_path
}

fn reserved() -> Vec<String> {
    vec!["launch".to_owned()]
}

#[test]
fn installs_a_directory_then_upgrades_atomically() {
    let work = tempfile::tempdir().unwrap();
    let root = work.path().join("plugins");

    let first = install::prepare(&package(work.path(), "demo", "1.0"), &root, &reserved())
        .unwrap()
        .commit()
        .unwrap();
    assert_eq!(first.previous, None);
    let link = fs::read_link(root.join("demo")).unwrap();
    assert!(link.starts_with(".store"), "{link:?}");
    let entrypoint = root.join("demo/bin/run");
    let mode = fs::metadata(&entrypoint).unwrap().permissions().mode() & 0o7777;
    assert_eq!(mode, 0o755, "setuid is dropped");

    let second = install::prepare(&package(work.path(), "demo", "2.0"), &root, &reserved())
        .unwrap()
        .commit()
        .unwrap();
    assert_eq!(second.previous.as_deref(), Some("1.0"));
    assert!(
        fs::read_to_string(root.join("demo/plugin.toml"))
            .unwrap()
            .contains("2.0")
    );
    let stored: Vec<_> = fs::read_dir(root.join(".store")).unwrap().collect();
    assert_eq!(stored.len(), 1, "the old version is removed");
    let leftovers: Vec<_> = fs::read_dir(&root)
        .unwrap()
        .filter_map(Result::ok)
        .map(|entry| entry.file_name())
        .filter(|name| name != "demo" && name != ".store")
        .collect();
    assert!(leftovers.is_empty(), "{leftovers:?}");

    install::uninstall(&root, "demo").unwrap();
    assert!(!root.join("demo").exists());
    assert_eq!(fs::read_dir(root.join(".store")).unwrap().count(), 0);
}

#[test]
fn installs_a_tarball_with_a_top_level_directory() {
    let work = tempfile::tempdir().unwrap();
    let text = manifest("tarred", "0.3", "");
    let path = archive(
        work.path(),
        "tarred.tar.gz",
        &[
            ("tarred/plugin.toml", text.as_bytes(), 0o644),
            ("tarred/bin/run", b"#!/bin/sh\n", 0o755),
        ],
    );
    let root = work.path().join("plugins");
    let installed = install::prepare(&path, &root, &reserved())
        .unwrap()
        .commit()
        .unwrap();
    assert_eq!(installed.manifest.id, "tarred");
    assert!(root.join("tarred/bin/run").is_file());
}

#[test]
fn hostile_packages_are_refused_and_leave_nothing_behind() {
    let work = tempfile::tempdir().unwrap();
    let root = work.path().join("plugins");
    let cases = [
        raw_archive(
            work.path(),
            "dotdot.tar.gz",
            b"../escape",
            tar::EntryType::Regular,
            b"",
        ),
        raw_archive(
            work.path(),
            "abs.tar.gz",
            b"/tmp/escape",
            tar::EntryType::Regular,
            b"",
        ),
        raw_archive(
            work.path(),
            "link.tar.gz",
            b"evil",
            tar::EntryType::Symlink,
            b"/etc",
        ),
        raw_archive(
            work.path(),
            "hard.tar.gz",
            b"evil",
            tar::EntryType::Link,
            b"/etc/passwd",
        ),
        raw_archive(
            work.path(),
            "fifo.tar.gz",
            b"evil",
            tar::EntryType::Fifo,
            b"",
        ),
    ];
    for case in &cases {
        let error = install::prepare(case, &root, &reserved()).unwrap_err();
        assert!(
            matches!(
                error,
                InstallError::UnsafePath(_) | InstallError::UnsupportedEntry { .. }
            ),
            "{}: {error}",
            case.display()
        );
    }
    assert!(!work.path().join("escape").exists());
    assert_eq!(fs::read_dir(&root).unwrap().count(), 0, "staging removed");

    let source = package(work.path(), "linked", "1");
    symlink("/etc/passwd", source.join("passwd")).unwrap();
    assert!(matches!(
        install::prepare(&source, &root, &reserved()),
        Err(InstallError::UnsupportedEntry { .. })
    ));

    let reserved_id = package(work.path(), "launch", "1");
    assert!(matches!(
        install::prepare(&reserved_id, &root, &reserved()),
        Err(InstallError::Reserved(_))
    ));

    let not_executable = package(work.path(), "plain", "1");
    fs::set_permissions(
        not_executable.join("bin/run"),
        fs::Permissions::from_mode(0o644),
    )
    .unwrap();
    assert!(matches!(
        install::prepare(&not_executable, &root, &reserved()),
        Err(InstallError::NotExecutable(_))
    ));
}

#[test]
fn uninstall_only_unlinks_development_symlinks() {
    let work = tempfile::tempdir().unwrap();
    let root = work.path().join("plugins");
    fs::create_dir_all(&root).unwrap();
    let checkout = package(work.path(), "dev", "1");
    symlink(&checkout, root.join("dev")).unwrap();
    install::uninstall(&root, "dev").unwrap();
    assert!(checkout.join("plugin.toml").is_file(), "checkout untouched");
    assert!(matches!(
        install::uninstall(&root, "dev"),
        Err(InstallError::NotInstalled(_))
    ));
}

fn host(work: &Path, system: &Path) -> PluginHost {
    let config = RuntimeConfig {
        host_version: "test".to_owned(),
        data_dir: work.join("data"),
        config_dir: work.join("config"),
        secrets: std::sync::Arc::new(askoala_plugin_runtime::settings::MemorySecrets::default()),
        sandbox: askoala_plugin_runtime::SandboxConfig {
            enabled: false,
            ..Default::default()
        },
        services: None,
    };
    let roots = vec![
        (work.join("data/plugins"), Source::User),
        (system.to_owned(), Source::System),
    ];
    PluginHost::with_roots(
        config,
        reserved(),
        StateStore::open(&work.join("state.sqlite")),
        roots,
    )
}

#[test]
fn host_tracks_grants_enabled_state_and_sources() {
    let work = tempfile::tempdir().unwrap();
    let system = work.path().join("system");
    package(&system, "sys", "1");
    fs::rename(system.join("sys-1"), system.join("sys")).unwrap();
    let host = host(work.path(), &system);

    let statuses = host.statuses();
    assert_eq!(statuses.len(), 1);
    assert_eq!(statuses[0].source, Source::System);
    assert_eq!(
        statuses[0].granted,
        ["storage"],
        "found plugins keep the manifest grants"
    );
    assert!(!statuses[0].removable());
    assert!(host.uninstall("sys", false).is_err());

    let prepared = host.prepare(&package(work.path(), "mine", "1")).unwrap();
    assert_eq!(prepared.manifest().capabilities, ["storage"]);
    host.install(prepared, Vec::new()).unwrap();
    let mine = || {
        host.statuses()
            .into_iter()
            .find(|status| status.manifest.id == "mine")
            .unwrap()
    };
    assert!(mine().granted.is_empty(), "nothing granted at install");
    assert!(mine().removable());
    assert_eq!(host.providers().len(), 2);

    host.set_granted("mine", "storage", true).unwrap();
    assert_eq!(mine().granted, ["storage"]);
    assert!(host.set_granted("mine", "clipboard", true).is_err());

    host.set_enabled("mine", false).unwrap();
    assert!(mine().health.is_none());
    assert_eq!(host.providers().len(), 1);

    // An upgrade keeps the user's choices.
    let upgrade = host.prepare(&package(work.path(), "mine", "2")).unwrap();
    let granted = host.granted("mine");
    host.install(upgrade, granted).unwrap();
    assert_eq!(mine().manifest.version, "2");
    assert!(!mine().enabled);
    assert_eq!(mine().granted, ["storage"]);

    fs::create_dir_all(work.path().join("data/plugin-data/mine")).unwrap();
    host.uninstall("mine", true).unwrap();
    assert!(!work.path().join("data/plugin-data/mine").exists());
    assert_eq!(host.statuses().len(), 1);
}
