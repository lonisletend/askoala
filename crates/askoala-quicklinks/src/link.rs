//! Quicklink storage: `quicklinks.toml` in the config directory, editable
//! by hand and through the `quicklinks` command.

use std::{
    fmt::Write as _,
    fs,
    io::{self, Write as _},
    path::{Path, PathBuf},
    time::SystemTime,
};

use serde::{Deserialize, Serialize};
use thiserror::Error;

pub const PLACEHOLDER: &str = "{query}";
const SCHEMES: &[&str] = &["http", "https", "mailto"];

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Link {
    /// Stable id; generated for hand-written entries that lack one.
    #[serde(default)]
    pub id: String,
    pub name: String,
    /// Typed in the root search; may be shared by several links.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub keyword: String,
    /// May contain `{query}`, replaced by the percent-encoded argument.
    pub url: String,
}

impl Link {
    #[must_use]
    pub fn takes_argument(&self) -> bool {
        self.url.contains(PLACEHOLDER)
    }

    /// The URL with `{query}` replaced by `argument`, percent-encoded.
    #[must_use]
    pub fn resolve(&self, argument: &str) -> String {
        self.url.replace(PLACEHOLDER, &encode(argument))
    }
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct File {
    #[serde(default, rename = "link")]
    links: Vec<Link>,
}

#[derive(Debug, Error)]
pub enum LinkError {
    #[error("cannot read {0}: {1}")]
    Read(String, io::Error),
    #[error("{0} is invalid: {1}")]
    Parse(String, String),
    #[error("cannot write {0}: {1}")]
    Write(String, io::Error),
}

/// Loads links; a missing file is an empty list. Entries without an id get
/// one derived from their content, so it stays stable across reloads.
///
/// # Errors
///
/// Fails when the file cannot be read or parsed.
pub fn load(path: &Path) -> Result<Vec<Link>, LinkError> {
    let text = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(LinkError::Read(path.display().to_string(), error)),
    };
    let file: File = toml::from_str(&text).map_err(|error| {
        LinkError::Parse(path.display().to_string(), error.message().to_owned())
    })?;
    let mut links = file.links;
    for (position, link) in links.iter_mut().enumerate() {
        if link.id.is_empty() {
            link.id = derived_id(link, position);
        }
    }
    Ok(links)
}

/// Writes all links atomically (temporary file, then rename).
///
/// # Errors
///
/// Fails when the directory or file cannot be written.
pub fn save(path: &Path, links: &[Link]) -> Result<(), LinkError> {
    let error = |source| LinkError::Write(path.display().to_string(), source);
    let mut text = String::from(
        "# Askoala quicklinks. Edit here or with the Quicklinks command (ql).\n\
         # `{query}` in a url is replaced by what you type after the keyword.\n\n",
    );
    let body = toml::to_string_pretty(&File {
        links: links.to_vec(),
    })
    .map_err(|source| error(io::Error::other(source)))?;
    text.push_str(&body);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(error)?;
    }
    let temporary = temporary_path(path);
    let mut file = fs::File::create(&temporary).map_err(error)?;
    file.write_all(text.as_bytes()).map_err(error)?;
    file.sync_all().map_err(error)?;
    fs::rename(&temporary, path).map_err(error)
}

fn temporary_path(path: &Path) -> PathBuf {
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(".tmp");
    path.with_file_name(name)
}

#[must_use]
pub fn modified(path: &Path) -> Option<SystemTime> {
    fs::metadata(path).and_then(|meta| meta.modified()).ok()
}

/// FNV-1a over the content: stable for hand-written entries.
fn derived_id(link: &Link, position: usize) -> String {
    let text = format!(
        "{}\u{1f}{}\u{1f}{}\u{1f}{position}",
        link.name, link.keyword, link.url
    );
    let hash = text.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
    });
    format!("{:012x}", hash & 0xffff_ffff_ffff)
}

/// A new random-enough id for links created in the launcher.
#[must_use]
pub fn new_id(existing: &[Link]) -> String {
    let nanos = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_nanos());
    let mut id = format!("{:012x}", nanos & 0xffff_ffff_ffff);
    while existing.iter().any(|link| link.id == id) {
        id.push('0');
    }
    id
}

/// Checks a URL template; returns a message for the user.
///
/// # Errors
///
/// Rejects schemes other than http, https and mailto, and web URLs
/// without a host.
pub fn validate_url(url: &str) -> Result<(), String> {
    let probe = url.replace(PLACEHOLDER, "x");
    let Some((scheme, rest)) = probe.split_once(':') else {
        return Err("Start the URL with https://, http:// or mailto:".to_owned());
    };
    let scheme = scheme.to_ascii_lowercase();
    if !SCHEMES.contains(&scheme.as_str()) {
        return Err(format!(
            "“{scheme}:” links are not allowed; use https://, http:// or mailto:"
        ));
    }
    if probe.chars().any(char::is_whitespace) {
        return Err("The URL must not contain spaces".to_owned());
    }
    if scheme != "mailto" {
        let host = rest
            .strip_prefix("//")
            .map(|rest| rest.split(['/', '?', '#']).next().unwrap_or_default())
            .unwrap_or_default();
        if host.is_empty() {
            return Err("The URL needs a host, e.g. https://example.com".to_owned());
        }
    }
    Ok(())
}

/// Keywords are typed in the root search: one word, lowercase.
///
/// # Errors
///
/// Rejects whitespace and uppercase letters.
pub fn validate_keyword(keyword: &str) -> Result<(), String> {
    if keyword.chars().any(char::is_whitespace) {
        return Err("The keyword must be a single word".to_owned());
    }
    if keyword.chars().any(char::is_uppercase) {
        return Err("Use lowercase letters for the keyword".to_owned());
    }
    if keyword.chars().count() > 32 {
        return Err("The keyword is too long".to_owned());
    }
    Ok(())
}

/// Percent-encodes everything except RFC 3986 unreserved characters.
#[must_use]
pub fn encode(text: &str) -> String {
    let mut encoded = String::with_capacity(text.len());
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            encoded.push(char::from(byte));
        } else {
            let _ = write!(encoded, "%{byte:02X}");
        }
    }
    encoded
}

/// `https://github.com/search?q={query}` → `github.com`.
#[must_use]
pub fn host(url: &str) -> Option<&str> {
    let rest = url.split_once("://")?.1;
    rest.split(['/', '?', '#'])
        .next()
        .filter(|host| !host.is_empty())
}

#[cfg(test)]
mod tests {
    use super::{Link, encode, host, load, save, validate_keyword, validate_url};

    #[test]
    fn resolves_and_encodes_the_argument() {
        let link = Link {
            id: "1".to_owned(),
            name: "GitHub".to_owned(),
            keyword: "gh".to_owned(),
            url: "https://github.com/search?q={query}&type=code".to_owned(),
        };
        assert!(link.takes_argument());
        assert_eq!(
            link.resolve("a b&c/中"),
            "https://github.com/search?q=a%20b%26c%2F%E4%B8%AD&type=code"
        );
        assert_eq!(encode("safe-._~"), "safe-._~");
        assert_eq!(host(&link.url), Some("github.com"));
    }

    #[test]
    fn validates_urls_and_keywords() {
        assert!(validate_url("https://example.com/{query}").is_ok());
        assert!(validate_url("mailto:someone@example.com").is_ok());
        assert!(validate_url("javascript:alert(1)").is_err());
        assert!(validate_url("file:///etc/passwd").is_err());
        assert!(validate_url("https:///nohost").is_err());
        assert!(validate_url("example.com").is_err());
        assert!(validate_url("https://a.com/x y").is_err());
        assert!(validate_keyword("gh").is_ok());
        assert!(validate_keyword("").is_ok());
        assert!(validate_keyword("g h").is_err());
        assert!(validate_keyword("GH").is_err());
    }

    #[test]
    fn hand_written_entries_get_stable_ids_and_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("quicklinks.toml");
        assert!(load(&path).unwrap().is_empty(), "missing file is empty");
        std::fs::write(
            &path,
            "[[link]]\nname = \"Docs\"\nurl = \"https://docs.rs/{query}\"\nkeyword = \"docs\"\n",
        )
        .unwrap();
        let first = load(&path).unwrap();
        assert_eq!(first, load(&path).unwrap(), "derived id is stable");
        save(&path, &first).unwrap();
        assert_eq!(load(&path).unwrap(), first);
        assert!(
            std::fs::read_to_string(&path)
                .unwrap()
                .starts_with("# Askoala quicklinks")
        );
        std::fs::write(&path, "[[link]\n").unwrap();
        assert!(load(&path).is_err());
    }
}
