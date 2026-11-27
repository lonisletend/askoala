//! Best-effort favicon fetcher and on-disk cache for Quicklinks.
//!
//! Fetches run on background threads via `curl` (so system TLS, redirects and
//! proxy environment variables work without pulling an HTTP stack into the
//! binary). Cached icons live in `$XDG_CACHE_HOME/askoala/favicons/<host>.<ext>`.

use std::{
    collections::HashSet,
    fs,
    io::Write as _,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{Arc, Mutex},
    thread,
};

use tracing::{debug, warn};

const EXTENSIONS: [&str; 5] = ["png", "svg", "ico", "webp", "jpg"];
const MAX_FAVICON_BYTES: usize = 512 * 1024;
const MAX_HTML_BYTES: usize = 128 * 1024;
const MAX_CANDIDATES: usize = 4;

pub struct FaviconCache {
    dir: PathBuf,
    in_flight: Arc<Mutex<HashSet<String>>>,
}

impl FaviconCache {
    #[must_use]
    pub fn new(dir: PathBuf) -> Self {
        Self {
            dir,
            in_flight: Arc::default(),
        }
    }

    /// Returns the cached favicon path for `url`'s host, if already downloaded.
    #[must_use]
    pub fn lookup(&self, url: &str) -> Option<PathBuf> {
        let (_, host) = origin(url)?;
        let stem = sanitize_host(host);
        EXTENSIONS
            .iter()
            .map(|ext| self.dir.join(format!("{stem}.{ext}")))
            .find(|path| path.is_file())
    }

    /// Spawns a background fetch for `url`'s favicon unless already cached
    /// (or already in flight). Calls `on_saved` when a new icon is written.
    pub fn fetch_async(&self, url: &str, force: bool, on_saved: Arc<dyn Fn() + Send + Sync>) {
        let Some((scheme, host)) = origin(url) else {
            return;
        };
        if !force && self.lookup(url).is_some() {
            return;
        }
        let key = sanitize_host(host);
        {
            let mut active = self
                .in_flight
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if !active.insert(key.clone()) {
                return;
            }
        }
        let dir = self.dir.clone();
        let scheme = scheme.to_owned();
        let host = host.to_owned();
        let in_flight = Arc::clone(&self.in_flight);
        let _ = thread::Builder::new()
            .name("askoala-favicon".to_owned())
            .spawn(move || {
                if let Some(path) = download_for_origin(&dir, &scheme, &host, &key) {
                    debug!(host = %host, path = %path.display(), "cached quicklink favicon");
                    on_saved();
                }
                if let Ok(mut active) = in_flight.lock() {
                    active.remove(&key);
                }
            });
    }
}

fn origin(url: &str) -> Option<(&str, &str)> {
    let (scheme, rest) = url.split_once("://")?;
    if !scheme.eq_ignore_ascii_case("http") && !scheme.eq_ignore_ascii_case("https") {
        return None;
    }
    let host = rest.split(['/', '?', '#']).next()?;
    if host.is_empty() || host.contains('{') || host.contains('}') {
        return None;
    }
    Some((scheme, host))
}

fn sanitize_host(host: &str) -> String {
    host.to_ascii_lowercase()
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || ch == '.' || ch == '-' {
                ch
            } else {
                '_'
            }
        })
        .collect()
}

fn download_for_origin(dir: &Path, scheme: &str, host: &str, stem: &str) -> Option<PathBuf> {
    let base = format!("{scheme}://{host}");
    let mut candidates = Vec::new();
    if let Some(html) = curl_get(&format!("{base}/"), MAX_HTML_BYTES) {
        let html_text = String::from_utf8_lossy(&html);
        for href in extract_icon_hrefs(&html_text) {
            if let Some(resolved) = resolve_href(&base, scheme, &href)
                && !candidates.contains(&resolved)
            {
                candidates.push(resolved);
            }
        }
    }
    let fallback = format!("{base}/favicon.ico");
    if !candidates.contains(&fallback) {
        candidates.push(fallback);
    }

    for candidate in candidates.into_iter().take(MAX_CANDIDATES) {
        let Some(bytes) = curl_get(&candidate, MAX_FAVICON_BYTES) else {
            continue;
        };
        let Some(ext) = detect_image_extension(&bytes) else {
            continue;
        };
        if let Ok(path) = save_icon(dir, stem, ext, &bytes) {
            return Some(path);
        }
    }
    None
}

fn curl_get(url: &str, max_bytes: usize) -> Option<Vec<u8>> {
    let output = Command::new("curl")
        .args([
            "-fsSL",
            "--connect-timeout",
            "4",
            "--max-time",
            "6",
            "--max-filesize",
            &max_bytes.to_string(),
            "-A",
            "Mozilla/5.0 (X11; Linux x86_64) Askoala/0.1",
            url,
        ])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    if !output.status.success() || output.stdout.is_empty() || output.stdout.len() > max_bytes {
        return None;
    }
    Some(output.stdout)
}

fn save_icon(dir: &Path, stem: &str, ext: &str, bytes: &[u8]) -> std::io::Result<PathBuf> {
    fs::create_dir_all(dir)?;
    for old_ext in EXTENSIONS {
        if old_ext != ext {
            let _ = fs::remove_file(dir.join(format!("{stem}.{old_ext}")));
        }
    }
    let path = dir.join(format!("{stem}.{ext}"));
    let tmp = dir.join(format!("{stem}.{ext}.tmp"));
    let mut file = fs::File::create(&tmp)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    fs::rename(&tmp, &path).inspect_err(|error| {
        warn!(%error, path = %path.display(), "cannot persist cached favicon");
    })?;
    Ok(path)
}

/// Extracts icon `href` values from `<link ...>` tags, preferring high-res
/// PNG/SVG/apple-touch-icon links over plain `.ico`.
fn extract_icon_hrefs(html: &str) -> Vec<String> {
    let mut scored: Vec<(u8, String)> = Vec::new();
    let lower = html.to_ascii_lowercase();
    let mut offset = 0;
    while let Some(pos) = lower[offset..].find("<link") {
        let start = offset + pos;
        let Some(end_rel) = lower[start..].find('>') else {
            break;
        };
        let tag = &html[start..=start + end_rel];
        offset = start + end_rel + 1;

        let Some(rel) = attr_value(tag, "rel") else {
            continue;
        };
        let rel_lower = rel.to_ascii_lowercase();
        let is_icon = rel_lower
            .split_whitespace()
            .any(|word| word == "icon" || word == "apple-touch-icon");
        if !is_icon {
            continue;
        }
        let Some(href) = attr_value(tag, "href") else {
            continue;
        };
        let href = href.trim();
        if href.is_empty() || href.starts_with("data:") {
            continue;
        }
        let href_lower = href.to_ascii_lowercase();
        let priority = if href_lower.contains(".svg") {
            0
        } else if rel_lower.contains("apple-touch-icon") || href_lower.contains(".png") {
            1
        } else {
            2
        };
        scored.push((priority, href.to_owned()));
    }
    scored.sort_by_key(|(priority, _)| *priority);
    scored.into_iter().map(|(_, href)| href).collect()
}

fn attr_value<'a>(tag: &'a str, name: &str) -> Option<&'a str> {
    let lower = tag.to_ascii_lowercase();
    let needle = format!("{name}=");
    let mut search = 0;
    while let Some(pos) = lower[search..].find(&needle) {
        let idx = search + pos;
        if idx > 0 {
            let prev = tag.as_bytes()[idx - 1];
            if !prev.is_ascii_whitespace() && prev != b'<' {
                search = idx + needle.len();
                continue;
            }
        }
        let rest = &tag[idx + needle.len()..];
        let rest = rest.trim_start();
        if let Some(quoted) = rest.strip_prefix('"') {
            return quoted.split('"').next();
        }
        if let Some(quoted) = rest.strip_prefix('\'') {
            return quoted.split('\'').next();
        }
        return rest
            .split(|ch: char| ch.is_ascii_whitespace() || ch == '>' || ch == '/')
            .next();
    }
    None
}

fn resolve_href(origin: &str, scheme: &str, href: &str) -> Option<String> {
    if href.starts_with("http://") || href.starts_with("https://") {
        Some(href.to_owned())
    } else if href.starts_with("//") {
        Some(format!("{scheme}:{href}"))
    } else if href.starts_with('/') {
        Some(format!("{origin}{href}"))
    } else if !href.contains(':') {
        Some(format!("{origin}/{href}"))
    } else {
        None
    }
}

fn detect_image_extension(bytes: &[u8]) -> Option<&'static str> {
    if bytes.len() >= 8 && &bytes[0..8] == b"\x89PNG\r\n\x1a\n" {
        return Some("png");
    }
    if bytes.len() >= 4 && &bytes[0..4] == b"\x00\x00\x01\x00" {
        return Some("ico");
    }
    if bytes.len() >= 3 && &bytes[0..3] == b"\xff\xd8\xff" {
        return Some("jpg");
    }
    if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        return Some("webp");
    }
    let head = std::str::from_utf8(&bytes[..bytes.len().min(512)]).ok()?;
    let trimmed = head.trim_start_matches(['\u{feff}', ' ', '\t', '\r', '\n']);
    if trimmed.starts_with("<svg") || (trimmed.starts_with("<?xml") && head.contains("<svg")) {
        return Some("svg");
    }
    None
}

#[cfg(test)]
mod tests {
    use super::{
        FaviconCache, detect_image_extension, extract_icon_hrefs, resolve_href, sanitize_host,
    };

    #[test]
    fn extracts_and_prioritizes_icon_links() {
        let html = r#"
            <html><head>
                <link rel="shortcut icon" href="/favicon.ico">
                <link rel="apple-touch-icon" href="/apple.png">
                <link rel="icon" type="image/svg+xml" href="https://cdn.example.com/logo.svg">
                <link rel="stylesheet" href="/app.css">
            </head></html>
        "#;
        assert_eq!(
            extract_icon_hrefs(html),
            [
                "https://cdn.example.com/logo.svg",
                "/apple.png",
                "/favicon.ico",
            ]
        );
        assert_eq!(
            resolve_href("https://example.com", "https", "/apple.png").as_deref(),
            Some("https://example.com/apple.png")
        );
        assert_eq!(
            resolve_href("https://example.com", "https", "//cdn.example.com/a.png").as_deref(),
            Some("https://cdn.example.com/a.png")
        );
    }

    #[test]
    fn detects_magic_headers_and_rejects_html() {
        assert_eq!(
            detect_image_extension(b"\x89PNG\r\n\x1a\nxxxx"),
            Some("png")
        );
        assert_eq!(detect_image_extension(b"\x00\x00\x01\x00xxxx"), Some("ico"));
        assert_eq!(
            detect_image_extension(b"<svg viewBox='0 0 16 16'/>"),
            Some("svg")
        );
        assert_eq!(detect_image_extension(b"<!doctype html><html>"), None);
    }

    #[test]
    fn looks_up_cached_favicon_by_host() {
        let dir = tempfile::tempdir().unwrap();
        let cache = FaviconCache::new(dir.path().to_path_buf());
        let file = dir
            .path()
            .join(format!("{}.png", sanitize_host("github.com")));
        std::fs::write(&file, b"\x89PNG\r\n\x1a\n").unwrap();
        assert_eq!(
            cache.lookup("https://github.com/search?q={query}"),
            Some(file)
        );
        assert_eq!(cache.lookup("mailto:a@example.com"), None);
    }
}
