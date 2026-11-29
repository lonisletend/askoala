//! Release update checking and verified self-update for Askoala.
//!
//! Queries GitHub Releases at most once every 24 hours in the background when
//! `updates.auto_check` is enabled, caches the result in
//! `$XDG_STATE_HOME/askoala/update-check.json`, and supports SHA-256 verified
//! in-place upgrades for user-local (`~/.local/bin/askoala`) installations.

use std::{
    fs::{self, File},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    process::Command,
    sync::{Arc, Mutex},
    thread,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use askoala_core::AppPaths;
use serde::{Deserialize, Serialize};
use tracing::{debug, info, warn};

pub(crate) const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");
pub(crate) const REPO_RELEASES_URL: &str = "https://github.com/lonisletend/askoala/releases";
const API_LATEST_URL: &str = "https://api.github.com/repos/lonisletend/askoala/releases/latest";
const CACHE_FILE: &str = "update-check.json";
const CHECK_INTERVAL_SECS: u64 = 24 * 60 * 60;
const API_TIMEOUT: Duration = Duration::from_secs(15);
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(120);
const MAX_API_BYTES: u64 = 2 * 1024 * 1024;
const MAX_DOWNLOAD_BYTES: u64 = 256 * 1024 * 1024;

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(crate) struct SemVer {
    pub major: u64,
    pub minor: u64,
    pub patch: u64,
}

impl SemVer {
    pub(crate) fn parse(raw: &str) -> Option<Self> {
        let trimmed = raw.trim();
        let without_v = trimmed
            .strip_prefix('v')
            .or_else(|| trimmed.strip_prefix('V'))
            .unwrap_or(trimmed);
        let without_build = without_v
            .split_once('+')
            .map_or(without_v, |(core, _)| core);
        // Stable auto-update ignores prerelease tags like 0.2.0-rc.1.
        if without_build.contains('-') {
            return None;
        }
        let mut parts = without_build.split('.');
        let major = parts.next()?.parse().ok()?;
        let minor = parts.next()?.parse().ok()?;
        let patch = parts.next()?.parse().ok()?;
        if parts.next().is_some() {
            return None;
        }
        Some(Self {
            major,
            minor,
            patch,
        })
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum InstallKind {
    UserLocal,
    SystemPackage,
}

pub(crate) fn detect_install_kind() -> InstallKind {
    std::env::current_exe().map_or(InstallKind::UserLocal, |path| classify_exe_path(&path))
}

fn classify_exe_path(path: &Path) -> InstallKind {
    if path.starts_with("/usr") || path.starts_with("/opt") || path.starts_with("/bin") {
        InstallKind::SystemPackage
    } else {
        InstallKind::UserLocal
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub(crate) struct ReleaseInfo {
    pub version: String,
    pub tag: String,
    pub html_url: String,
    pub notes: String,
    pub tarball_name: Option<String>,
    pub tarball_url: Option<String>,
    pub rpm_url: Option<String>,
    pub checksums_url: Option<String>,
}

impl ReleaseInfo {
    pub(crate) fn is_newer_than_current(&self) -> bool {
        let Some(current) = SemVer::parse(CURRENT_VERSION) else {
            return false;
        };
        let Some(remote) = SemVer::parse(&self.version) else {
            return false;
        };
        remote > current
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum UpdateStatus {
    Idle,
    UpToDate {
        checked_at: u64,
    },
    NoReleases {
        checked_at: u64,
    },
    Available {
        release: ReleaseInfo,
        checked_at: u64,
    },
    Failed {
        message: String,
    },
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum CheckOutcome {
    UpToDate,
    NoReleases,
    Available(ReleaseInfo),
}

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
struct UpdateCache {
    last_checked_unix: u64,
    latest: Option<ReleaseInfo>,
}

pub(crate) struct UpdateMonitor {
    paths: AppPaths,
    state: Mutex<MonitorState>,
}

struct MonitorState {
    last_checked_unix: u64,
    status: UpdateStatus,
}

impl UpdateMonitor {
    pub(crate) fn new(paths: AppPaths) -> Self {
        let cache = load_cache(&paths);
        let status = match &cache.latest {
            Some(release) if release.is_newer_than_current() => UpdateStatus::Available {
                release: release.clone(),
                checked_at: cache.last_checked_unix,
            },
            Some(_) if cache.last_checked_unix > 0 => UpdateStatus::UpToDate {
                checked_at: cache.last_checked_unix,
            },
            None if cache.last_checked_unix > 0 => UpdateStatus::NoReleases {
                checked_at: cache.last_checked_unix,
            },
            _ => UpdateStatus::Idle,
        };
        Self {
            paths,
            state: Mutex::new(MonitorState {
                last_checked_unix: cache.last_checked_unix,
                status,
            }),
        }
    }

    pub(crate) fn status(&self) -> UpdateStatus {
        self.state
            .lock()
            .map_or(UpdateStatus::Idle, |guard| guard.status.clone())
    }

    pub(crate) fn available(&self) -> Option<ReleaseInfo> {
        match self.status() {
            UpdateStatus::Available { release, .. } if release.is_newer_than_current() => {
                Some(release)
            }
            _ => None,
        }
    }

    /// Spawns a non-blocking background update check if enabled and the cache
    /// is older than 24 hours.
    pub(crate) fn spawn_background_check(self: &Arc<Self>, enabled: bool) {
        if !enabled {
            debug!("automatic update check disabled");
            return;
        }
        let now = unix_now();
        let last_checked = self.state.lock().map_or(0, |guard| guard.last_checked_unix);
        if now.saturating_sub(last_checked) < CHECK_INTERVAL_SECS {
            debug!(last_checked, "skipping background update check (cached)");
            return;
        }
        let monitor = Arc::clone(self);
        if let Err(error) = thread::Builder::new()
            .name("askoala-update-check".to_owned())
            .spawn(move || match monitor.check_now() {
                Ok(CheckOutcome::Available(release)) => {
                    info!(
                        current = CURRENT_VERSION,
                        latest = %release.version,
                        "new Askoala release available"
                    );
                }
                Ok(CheckOutcome::UpToDate) => {
                    debug!(version = CURRENT_VERSION, "Askoala is up to date");
                }
                Ok(CheckOutcome::NoReleases) => {
                    debug!("no published GitHub releases yet");
                }
                Err(error) => {
                    warn!(%error, "background update check failed");
                }
            })
        {
            warn!(%error, "failed to spawn update check thread");
        }
    }

    /// Performs a synchronous check against GitHub Releases and refreshes cache.
    pub(crate) fn check_now(&self) -> Result<CheckOutcome, String> {
        self.check_from_url(API_LATEST_URL)
    }

    fn check_from_url(&self, url: &str) -> Result<CheckOutcome, String> {
        let checked_at = unix_now();
        match fetch_latest_release(url, std::env::consts::ARCH) {
            Ok(Some(release)) => {
                let cache = UpdateCache {
                    last_checked_unix: checked_at,
                    latest: Some(release.clone()),
                };
                save_cache(&self.paths, &cache);
                let outcome = if release.is_newer_than_current() {
                    if let Ok(mut state) = self.state.lock() {
                        state.last_checked_unix = checked_at;
                        state.status = UpdateStatus::Available {
                            release: release.clone(),
                            checked_at,
                        };
                    }
                    CheckOutcome::Available(release)
                } else {
                    if let Ok(mut state) = self.state.lock() {
                        state.last_checked_unix = checked_at;
                        state.status = UpdateStatus::UpToDate { checked_at };
                    }
                    CheckOutcome::UpToDate
                };
                Ok(outcome)
            }
            Ok(None) => {
                let cache = UpdateCache {
                    last_checked_unix: checked_at,
                    latest: None,
                };
                save_cache(&self.paths, &cache);
                if let Ok(mut state) = self.state.lock() {
                    state.last_checked_unix = checked_at;
                    state.status = UpdateStatus::NoReleases { checked_at };
                }
                Ok(CheckOutcome::NoReleases)
            }
            Err(message) => {
                if let Ok(mut state) = self.state.lock() {
                    state.status = UpdateStatus::Failed {
                        message: message.clone(),
                    };
                }
                Err(message)
            }
        }
    }
}

/// Downloads, SHA-256 verifies, extracts, and runs `install.sh` for a release.
///
/// Only runs for user-local installations (`~/.local/bin/askoala`). When
/// `restart_via_script` is `false`, `install.sh` is invoked with
/// `ASKOALA_NO_RESTART=1` so an in-daemon caller can perform a graceful
/// restart itself after the installer completes.
pub(crate) fn install_release(
    release: &ReleaseInfo,
    restart_via_script: bool,
) -> Result<String, String> {
    if detect_install_kind() == InstallKind::SystemPackage {
        let hint = release
            .rpm_url
            .as_deref()
            .unwrap_or(release.html_url.as_str());
        return Err(format!(
            "Askoala is installed as a system package. Upgrade with `sudo dnf upgrade` or download the RPM from {hint}."
        ));
    }

    let tarball_name = release.tarball_name.as_deref().ok_or_else(|| {
        format!(
            "Release {} does not include a Linux tarball for {}.",
            release.tag,
            std::env::consts::ARCH
        )
    })?;
    let tarball_url = release
        .tarball_url
        .as_deref()
        .ok_or_else(|| format!("Release {} has no downloadable tarball URL.", release.tag))?;
    let checksums_url = release.checksums_url.as_deref().ok_or_else(|| {
        format!(
            "Release {} is missing SHA256SUMS; refusing unverified install.",
            release.tag
        )
    })?;

    validate_download_url(checksums_url)?;
    validate_download_url(tarball_url)?;

    let checksums_text = fetch_text(checksums_url, API_TIMEOUT, MAX_API_BYTES)?;
    let expected_sha = parse_sha256sums(&checksums_text, tarball_name).ok_or_else(|| {
        format!("SHA256SUMS does not contain a checksum for {tarball_name}; aborting.")
    })?;

    let temp_dir =
        tempfile::tempdir().map_err(|error| format!("Failed to create temp dir: {error}"))?;
    let tarball_path = temp_dir.path().join(tarball_name);
    download_to_file(tarball_url, &tarball_path)?;

    verify_sha256(&tarball_path, &expected_sha)?;

    let extract_dir = temp_dir.path().join("extract");
    fs::create_dir_all(&extract_dir)
        .map_err(|error| format!("Failed to create extraction directory: {error}"))?;

    let tar_output = Command::new("tar")
        .arg("-xzf")
        .arg(&tarball_path)
        .arg("-C")
        .arg(&extract_dir)
        .output()
        .map_err(|error| format!("Failed to run tar: {error}"))?;
    if !tar_output.status.success() {
        let stderr = String::from_utf8_lossy(&tar_output.stderr);
        return Err(format!(
            "Failed to extract release archive: {}",
            stderr.trim()
        ));
    }

    let installer = find_install_script(&extract_dir)
        .ok_or_else(|| "Release archive does not contain install.sh.".to_owned())?;

    let mut command = Command::new("bash");
    command.arg(&installer);
    if !restart_via_script {
        command.env("ASKOALA_NO_RESTART", "1");
    }
    let output = command
        .output()
        .map_err(|error| format!("Failed to run install.sh: {error}"))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let stdout = String::from_utf8_lossy(&output.stdout);
        let detail = if stderr.trim().is_empty() {
            stdout.trim()
        } else {
            stderr.trim()
        };
        return Err(format!("Installer failed: {detail}"));
    }

    Ok(format!("Updated Askoala to {}.", release.tag))
}

fn find_install_script(extract_dir: &Path) -> Option<PathBuf> {
    let direct = extract_dir.join("install.sh");
    if direct.is_file() {
        return Some(direct);
    }
    let entries = fs::read_dir(extract_dir).ok()?;
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            let nested = path.join("install.sh");
            if nested.is_file() {
                return Some(nested);
            }
        }
    }
    None
}

fn verify_sha256(file_path: &Path, expected_hex: &str) -> Result<(), String> {
    let output = Command::new("sha256sum")
        .arg(file_path)
        .output()
        .map_err(|error| format!("Failed to run sha256sum: {error}"))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(format!("sha256sum failed: {}", stderr.trim()));
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    let actual = stdout
        .split_whitespace()
        .next()
        .ok_or_else(|| "Unexpected empty output from sha256sum.".to_owned())?;
    if !actual.eq_ignore_ascii_case(expected_hex) {
        return Err(format!(
            "SHA-256 checksum mismatch for download (expected {expected_hex}, got {actual})."
        ));
    }
    Ok(())
}

fn build_agent(url: &str, timeout: Duration) -> ureq::Agent {
    let mut builder = ureq::Agent::config_builder()
        .timeout_connect(Some(API_TIMEOUT))
        .timeout_global(Some(timeout))
        .http_status_as_error(false);
    if is_loopback_url(url) {
        builder = builder.proxy(None);
    }
    builder.build().into()
}

fn is_loopback_url(url: &str) -> bool {
    let rest = url
        .strip_prefix("http://")
        .or_else(|| url.strip_prefix("https://"))
        .unwrap_or(url);
    let host = rest.split(['/', ':']).next().unwrap_or("");
    matches!(host, "127.0.0.1" | "localhost")
}

fn validate_download_url(url: &str) -> Result<(), String> {
    if url.starts_with("https://") {
        return Ok(());
    }
    #[cfg(test)]
    if url.starts_with("http://127.0.0.1:") || url.starts_with("http://localhost:") {
        return Ok(());
    }
    Err(format!("Refusing non-HTTPS download URL: {url}"))
}

fn user_agent() -> String {
    format!("askoala/{CURRENT_VERSION}")
}

fn fetch_latest_release(url: &str, arch: &str) -> Result<Option<ReleaseInfo>, String> {
    let agent = build_agent(url, API_TIMEOUT);
    let response = agent
        .get(url)
        .header("user-agent", &user_agent())
        .header("accept", "application/vnd.github+json")
        .header("x-github-api-version", "2022-11-28")
        .call()
        .map_err(|error| format!("Update check request failed: {error}"))?;

    let status = response.status().as_u16();
    if status == 404 {
        return Ok(None);
    }
    let mut body = String::new();
    response
        .into_body()
        .into_reader()
        .take(MAX_API_BYTES)
        .read_to_string(&mut body)
        .map_err(|error| format!("Failed to read update response: {error}"))?;

    if !(200..300).contains(&status) {
        return Err(format!("GitHub API returned HTTP {status}"));
    }

    parse_github_release(&body, arch)
}

fn fetch_text(url: &str, timeout: Duration, limit: u64) -> Result<String, String> {
    let agent = build_agent(url, timeout);
    let response = agent
        .get(url)
        .header("user-agent", &user_agent())
        .call()
        .map_err(|error| format!("Download failed: {error}"))?;
    let status = response.status().as_u16();
    if !(200..300).contains(&status) {
        return Err(format!("Download failed with HTTP {status}"));
    }
    let mut text = String::new();
    response
        .into_body()
        .into_reader()
        .take(limit)
        .read_to_string(&mut text)
        .map_err(|error| format!("Failed to read downloaded text: {error}"))?;
    Ok(text)
}

fn download_to_file(url: &str, dest: &Path) -> Result<(), String> {
    let agent = build_agent(url, DOWNLOAD_TIMEOUT);
    let response = agent
        .get(url)
        .header("user-agent", &user_agent())
        .call()
        .map_err(|error| format!("Download failed: {error}"))?;
    let status = response.status().as_u16();
    if !(200..300).contains(&status) {
        return Err(format!("Download failed with HTTP {status}"));
    }
    let mut reader = response
        .into_body()
        .into_reader()
        .take(MAX_DOWNLOAD_BYTES + 1);
    let mut file =
        File::create(dest).map_err(|error| format!("Failed to create download file: {error}"))?;
    let copied = io::copy(&mut reader, &mut file)
        .map_err(|error| format!("Failed while downloading archive: {error}"))?;
    if copied > MAX_DOWNLOAD_BYTES {
        return Err("Downloaded archive exceeded safety size limit.".to_owned());
    }
    file.flush()
        .map_err(|error| format!("Failed to flush downloaded file: {error}"))?;
    Ok(())
}

#[derive(Deserialize)]
struct GithubRelease {
    tag_name: String,
    #[serde(default)]
    html_url: String,
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
    #[serde(default)]
    assets: Vec<GithubAsset>,
}

#[derive(Deserialize)]
struct GithubAsset {
    name: String,
    browser_download_url: String,
}

fn parse_github_release(json: &str, arch: &str) -> Result<Option<ReleaseInfo>, String> {
    let release: GithubRelease =
        serde_json::from_str(json).map_err(|error| format!("Invalid release JSON: {error}"))?;
    if release.draft || release.prerelease {
        return Ok(None);
    }
    let Some(parsed) = SemVer::parse(&release.tag_name) else {
        return Ok(None);
    };
    let version = format!("{}.{}.{}", parsed.major, parsed.minor, parsed.patch);
    let tarball_suffix = format!("-linux-{arch}.tar.gz");
    let rpm_suffix = format!(".{arch}.rpm");

    let mut tarball_name = None;
    let mut tarball_url = None;
    let mut rpm_url = None;
    let mut checksums_url = None;

    for asset in release.assets {
        if asset.name == "SHA256SUMS" {
            checksums_url = Some(asset.browser_download_url);
        } else if asset.name.ends_with(&tarball_suffix) && tarball_url.is_none() {
            tarball_name = Some(asset.name);
            tarball_url = Some(asset.browser_download_url);
        } else if asset.name.ends_with(&rpm_suffix) && rpm_url.is_none() {
            rpm_url = Some(asset.browser_download_url);
        }
    }

    let html_url = if release.html_url.is_empty() {
        format!("{REPO_RELEASES_URL}/tag/{}", release.tag_name)
    } else {
        release.html_url
    };

    Ok(Some(ReleaseInfo {
        version,
        tag: release.tag_name,
        html_url,
        notes: release.body.unwrap_or_default().trim().to_owned(),
        tarball_name,
        tarball_url,
        rpm_url,
        checksums_url,
    }))
}

fn parse_sha256sums(contents: &str, target_filename: &str) -> Option<String> {
    for line in contents.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let mut parts = trimmed.splitn(2, char::is_whitespace);
        let hash = parts.next()?.trim();
        let rest = parts.next()?.trim();
        let filename = rest
            .strip_prefix('*')
            .unwrap_or(rest)
            .strip_prefix("./")
            .unwrap_or_else(|| rest.strip_prefix('*').unwrap_or(rest));
        if filename == target_filename
            && hash.len() == 64
            && hash.bytes().all(|byte| byte.is_ascii_hexdigit())
        {
            return Some(hash.to_ascii_lowercase());
        }
    }
    None
}

fn cache_path(paths: &AppPaths) -> PathBuf {
    paths.state_dir.join(CACHE_FILE)
}

fn load_cache(paths: &AppPaths) -> UpdateCache {
    let path = cache_path(paths);
    fs::read_to_string(&path)
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}

fn save_cache(paths: &AppPaths, cache: &UpdateCache) {
    let path = cache_path(paths);
    if let Ok(json) = serde_json::to_string_pretty(cache)
        && let Err(error) = fs::write(&path, json)
    {
        warn!(path = %path.display(), %error, "failed to save update cache");
    }
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| duration.as_secs())
}

#[cfg(test)]
mod tests {
    use std::{
        io::{Read, Write},
        net::TcpListener,
    };

    use tempfile::TempDir;

    use super::*;

    #[test]
    fn semver_parsing_and_ordering() {
        assert_eq!(
            SemVer::parse("v0.2.0"),
            Some(SemVer {
                major: 0,
                minor: 2,
                patch: 0
            })
        );
        assert_eq!(
            SemVer::parse("1.10.3+build.4"),
            Some(SemVer {
                major: 1,
                minor: 10,
                patch: 3
            })
        );
        assert!(SemVer::parse("v0.2.0").unwrap() > SemVer::parse("0.1.9").unwrap());
        assert!(SemVer::parse("v0.2.0-rc.1").is_none());
        assert!(SemVer::parse("v0.2").is_none());
        assert!(SemVer::parse("not-a-version").is_none());
    }

    #[test]
    fn classifies_install_paths() {
        assert_eq!(
            classify_exe_path(Path::new("/usr/bin/askoala")),
            InstallKind::SystemPackage
        );
        assert_eq!(
            classify_exe_path(Path::new("/opt/askoala/bin/askoala")),
            InstallKind::SystemPackage
        );
        assert_eq!(
            classify_exe_path(Path::new("/home/alice/.local/bin/askoala")),
            InstallKind::UserLocal
        );
    }

    #[test]
    fn parses_github_release_assets() {
        let json = r###"{
            "tag_name": "v0.2.0",
            "html_url": "https://github.com/lonisletend/askoala/releases/tag/v0.2.0",
            "body": "## Changes\n- Added auto-updater",
            "draft": false,
            "prerelease": false,
            "assets": [
                {
                    "name": "askoala-v0.2.0-linux-x86_64.tar.gz",
                    "browser_download_url": "https://example.invalid/askoala-v0.2.0-linux-x86_64.tar.gz"
                },
                {
                    "name": "askoala-0.2.0-1.fc42.x86_64.rpm",
                    "browser_download_url": "https://example.invalid/askoala-0.2.0-1.fc42.x86_64.rpm"
                },
                {
                    "name": "SHA256SUMS",
                    "browser_download_url": "https://example.invalid/SHA256SUMS"
                }
            ]
        }"###;
        let info = parse_github_release(json, "x86_64").unwrap().unwrap();
        assert_eq!(info.version, "0.2.0");
        assert_eq!(info.tag, "v0.2.0");
        assert_eq!(
            info.tarball_name.as_deref(),
            Some("askoala-v0.2.0-linux-x86_64.tar.gz")
        );
        assert!(info.tarball_url.is_some());
        assert!(info.rpm_url.is_some());
        assert!(info.checksums_url.is_some());
        assert!(info.notes.contains("Added auto-updater"));

        let prerelease = r#"{"tag_name":"v0.3.0","prerelease":true,"assets":[]}"#;
        assert!(
            parse_github_release(prerelease, "x86_64")
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn parses_sha256sums_lines() {
        let digest = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
        let text = format!(
            "# release checksums\n\
             {digest}  askoala-v0.2.0-linux-x86_64.tar.gz\n\
             AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA *./other.rpm\n"
        );
        assert_eq!(
            parse_sha256sums(&text, "askoala-v0.2.0-linux-x86_64.tar.gz").as_deref(),
            Some(digest)
        );
        assert_eq!(
            parse_sha256sums(&text, "other.rpm").as_deref(),
            Some("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa")
        );
        assert!(parse_sha256sums(&text, "missing.tar.gz").is_none());
    }

    fn test_paths(root: &TempDir) -> AppPaths {
        let dir = |name: &str| root.path().join(name);
        AppPaths::from_roots(
            &dir("config"),
            &dir("state"),
            &dir("cache"),
            &dir("data"),
            &dir("run"),
        )
        .unwrap()
    }

    #[test]
    fn cache_round_trips_and_loads_available_release() {
        let root = TempDir::new().unwrap();
        let paths = test_paths(&root);
        let release = ReleaseInfo {
            version: "99.0.0".to_owned(),
            tag: "v99.0.0".to_owned(),
            html_url: "https://github.com/lonisletend/askoala/releases/tag/v99.0.0".to_owned(),
            notes: "New release".to_owned(),
            tarball_name: None,
            tarball_url: None,
            rpm_url: None,
            checksums_url: None,
        };
        save_cache(
            &paths,
            &UpdateCache {
                last_checked_unix: unix_now(),
                latest: Some(release.clone()),
            },
        );
        let monitor = UpdateMonitor::new(paths);
        assert_eq!(monitor.available(), Some(release));
    }

    #[test]
    fn handles_mock_release_api_responses() {
        let root = TempDir::new().unwrap();
        let paths = test_paths(&root);
        let monitor = UpdateMonitor::new(paths);

        // 1) 404 -> NoReleases
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut buf = [0_u8; 1024];
            let _ = stream.read(&mut buf);
            let _ = stream.write_all(
                b"HTTP/1.1 404 Not Found\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}",
            );
        });
        let outcome = monitor
            .check_from_url(&format!("http://{addr}/releases/latest"))
            .unwrap();
        server.join().unwrap();
        assert_eq!(outcome, CheckOutcome::NoReleases);

        // 2) 200 OK with newer release -> Available
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let body = r#"{"tag_name":"v99.1.0","html_url":"https://example.invalid/v99.1.0","body":"Hello","assets":[]}"#;
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut buf = [0_u8; 1024];
            let _ = stream.read(&mut buf);
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = stream.write_all(resp.as_bytes());
        });
        let outcome = monitor
            .check_from_url(&format!("http://{addr}/releases/latest"))
            .unwrap();
        server.join().unwrap();
        assert!(matches!(outcome, CheckOutcome::Available(r) if r.tag == "v99.1.0"));
        assert!(monitor.available().is_some());
    }
}
