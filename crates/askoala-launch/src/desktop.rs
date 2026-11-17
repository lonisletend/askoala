//! Desktop Entry parsing and visibility rules
//! (<https://specifications.freedesktop.org/desktop-entry-spec/latest/>).

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
};

/// Locale preference list for localized keys, most specific first:
/// `zh_CN.UTF-8@x` gives `["zh_CN@x", "zh_CN", "zh@x", "zh"]`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Locale(Vec<String>);

impl Locale {
    /// From `LC_ALL`, `LC_MESSAGES` or `LANG`, in that order.
    #[must_use]
    pub fn from_env() -> Self {
        let value = ["LC_ALL", "LC_MESSAGES", "LANG"]
            .iter()
            .find_map(|name| std::env::var(name).ok().filter(|value| !value.is_empty()))
            .unwrap_or_default();
        Self::parse(&value)
    }

    #[must_use]
    pub fn parse(value: &str) -> Self {
        if value.is_empty() || value == "C" || value == "POSIX" {
            return Self::default();
        }
        let (rest, modifier) = value
            .split_once('@')
            .map_or((value, None), |(rest, modifier)| (rest, Some(modifier)));
        let rest = rest.split('.').next().unwrap_or(rest);
        let (language, country) = rest
            .split_once('_')
            .map_or((rest, None), |(language, country)| {
                (language, Some(country))
            });
        let mut keys = Vec::new();
        if let (Some(country), Some(modifier)) = (country, modifier) {
            keys.push(format!("{language}_{country}@{modifier}"));
        }
        if let Some(country) = country {
            keys.push(format!("{language}_{country}"));
        }
        if let Some(modifier) = modifier {
            keys.push(format!("{language}@{modifier}"));
        }
        keys.push(language.to_owned());
        Self(keys)
    }
}

/// The parsed `[Desktop Entry]` group of one `.desktop` file.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DesktopEntry {
    /// Desktop file ID, e.g. `org.gnome.Nautilus.desktop`.
    pub id: String,
    pub path: PathBuf,
    pub name: String,
    pub generic_name: Option<String>,
    pub comment: Option<String>,
    pub keywords: Vec<String>,
    pub icon: Option<String>,
    /// First word of `Exec`, without path, for matching ("code", "firefox").
    pub executable: Option<String>,
    entry_type: Option<String>,
    hidden: bool,
    no_display: bool,
    only_show_in: Vec<String>,
    not_show_in: Vec<String>,
    try_exec: Option<String>,
}

impl DesktopEntry {
    /// Parses file contents; `None` when there is no `[Desktop Entry]` group
    /// or no `Name`.
    #[must_use]
    pub fn parse(id: &str, path: &Path, text: &str, locale: &Locale) -> Option<Self> {
        let fields = desktop_entry_group(text)?;
        let localized = |key: &str| {
            locale
                .0
                .iter()
                .find_map(|variant| fields.get(&format!("{key}[{variant}]")))
                .or_else(|| fields.get(key))
                .map(|value| unescape(value))
                .filter(|value| !value.is_empty())
        };
        // Lists are split before unescaping, or `\;` would become a separator.
        let localized_raw = |key: &str| {
            locale
                .0
                .iter()
                .find_map(|variant| fields.get(&format!("{key}[{variant}]")))
                .or_else(|| fields.get(key))
                .cloned()
        };
        let boolean = |key: &str| fields.get(key).is_some_and(|value| value.trim() == "true");
        let list = |key: &str| split_list(fields.get(key).map_or("", String::as_str));
        Some(Self {
            id: id.to_owned(),
            path: path.to_owned(),
            name: localized("Name")?,
            generic_name: localized("GenericName"),
            comment: localized("Comment"),
            keywords: localized_raw("Keywords")
                .map(|value| split_list(&value))
                .unwrap_or_default(),
            icon: fields
                .get("Icon")
                .map(|value| unescape(value))
                .filter(|icon| !icon.is_empty()),
            executable: fields.get("Exec").and_then(|exec| executable_name(exec)),
            entry_type: fields.get("Type").cloned(),
            hidden: boolean("Hidden"),
            no_display: boolean("NoDisplay"),
            only_show_in: list("OnlyShowIn"),
            not_show_in: list("NotShowIn"),
            try_exec: fields.get("TryExec").map(|value| unescape(value)),
        })
    }

    /// Whether the entry belongs in an application launcher for `desktops`
    /// (the `XDG_CURRENT_DESKTOP` list).
    #[must_use]
    pub fn is_visible(&self, desktops: &[String], path_lookup: impl Fn(&str) -> bool) -> bool {
        if self.entry_type.as_deref() != Some("Application") || self.hidden || self.no_display {
            return false;
        }
        let shown_here = |list: &[String]| list.iter().any(|desktop| desktops.contains(desktop));
        if !self.only_show_in.is_empty() && !shown_here(&self.only_show_in) {
            return false;
        }
        if shown_here(&self.not_show_in) {
            return false;
        }
        self.try_exec.as_deref().is_none_or(path_lookup)
    }

    /// Hidden entries still shadow lower-priority entries with the same ID.
    #[must_use]
    pub fn is_hidden(&self) -> bool {
        self.hidden
    }
}

fn desktop_entry_group(text: &str) -> Option<HashMap<String, String>> {
    let mut fields = HashMap::new();
    let mut in_group = false;
    let mut found = false;
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if line.starts_with('[') {
            in_group = line == "[Desktop Entry]";
            found |= in_group;
            continue;
        }
        if in_group && let Some((key, value)) = line.split_once('=') {
            // The first occurrence of a key wins.
            fields
                .entry(key.trim().to_owned())
                .or_insert_with(|| value.trim().to_owned());
        }
    }
    found.then_some(fields)
}

/// Handles the `\s \n \t \r \\` escapes of string values.
fn unescape(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    let mut chars = value.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('s') => out.push(' '),
            Some('n') => out.push('\n'),
            Some('t') => out.push('\t'),
            Some('r') => out.push('\r'),
            Some(other) => out.push(other),
            None => out.push('\\'),
        }
    }
    out
}

/// Splits a `;`-separated list, honouring `\;` escapes.
fn split_list(value: &str) -> Vec<String> {
    let mut items = Vec::new();
    let mut current = String::new();
    let mut chars = value.chars();
    while let Some(c) = chars.next() {
        match c {
            '\\' => match chars.next() {
                Some(';') => current.push(';'),
                Some(other) => {
                    current.push('\\');
                    current.push(other);
                }
                None => {}
            },
            ';' => items.push(std::mem::take(&mut current)),
            other => current.push(other),
        }
    }
    items.push(current);
    items
        .into_iter()
        .map(|item| unescape(item.trim()))
        .filter(|item| !item.is_empty())
        .collect()
}

/// The program name in `Exec`, skipping `env VAR=x` and flatpak wrappers.
fn executable_name(exec: &str) -> Option<String> {
    let mut words = exec.split_whitespace().map(|word| word.trim_matches('"'));
    let mut word = words.next()?;
    if word.ends_with("/env") || word == "env" {
        word = words.find(|word| !word.contains('=') && !word.starts_with('-'))?;
    }
    if word.ends_with("/flatpak") || word == "flatpak" {
        // flatpak run --branch=stable --command=foo org.app.Id
        return words
            .find(|word| !word.starts_with('-') && *word != "run")
            .map(|app| app.rsplit('.').next().unwrap_or(app).to_lowercase());
    }
    Path::new(word)
        .file_name()
        .and_then(|name| name.to_str())
        .filter(|name| !name.starts_with('%'))
        .map(str::to_owned)
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::{DesktopEntry, Locale, executable_name, split_list};

    const FIREFOX: &str = "\
[Desktop Entry]
Version=1.0
Name=Firefox
Name[zh_CN]=Firefox 网络浏览器
GenericName=Web Browser
GenericName[zh_CN]=网络浏览器
Comment=Browse the Web
Keywords=Internet;WWW;Browser;Web\\;Explorer;
Keywords[zh_CN]=互联网;浏览器;
Exec=firefox %u
Icon=org.mozilla.firefox
Type=Application

[Desktop Action new-window]
Name=New Window
Exec=firefox --new-window %u
";

    fn parse(text: &str, locale: &str) -> DesktopEntry {
        DesktopEntry::parse("app.desktop", Path::new("/x"), text, &Locale::parse(locale)).unwrap()
    }

    #[test]
    fn locale_fallback_order() {
        assert_eq!(
            Locale::parse("zh_CN.UTF-8@pinyin").0,
            ["zh_CN@pinyin", "zh_CN", "zh@pinyin", "zh"]
        );
        assert_eq!(Locale::parse("de").0, ["de"]);
        assert!(Locale::parse("C").0.is_empty());
    }

    #[test]
    fn picks_localized_values_and_ignores_other_groups() {
        let entry = parse(FIREFOX, "zh_CN.UTF-8");
        assert_eq!(entry.name, "Firefox 网络浏览器");
        assert_eq!(entry.generic_name.as_deref(), Some("网络浏览器"));
        assert_eq!(entry.keywords, ["互联网", "浏览器"]);
        assert_eq!(entry.executable.as_deref(), Some("firefox"));

        let english = parse(FIREFOX, "en_US.UTF-8");
        assert_eq!(english.name, "Firefox");
        assert_eq!(
            english.keywords,
            ["Internet", "WWW", "Browser", "Web;Explorer"]
        );
    }

    #[test]
    fn visibility_rules() {
        let desktops = vec!["GNOME".to_owned()];
        let visible = |extra: &str| {
            parse(
                &format!("[Desktop Entry]\nName=A\nType=Application\nExec=a\n{extra}"),
                "C",
            )
            .is_visible(&desktops, |program| program == "present")
        };
        assert!(visible(""));
        assert!(!visible("NoDisplay=true"));
        assert!(!visible("Hidden=true"));
        assert!(!visible("OnlyShowIn=KDE;"));
        assert!(visible("OnlyShowIn=KDE;GNOME;"));
        assert!(!visible("NotShowIn=GNOME;"));
        assert!(!visible("TryExec=missing"));
        assert!(visible("TryExec=present"));
        let link = parse("[Desktop Entry]\nName=L\nType=Link\nURL=x", "C");
        assert!(!link.is_visible(&desktops, |_| true));
    }

    #[test]
    fn rejects_files_without_entry_group_or_name() {
        let locale = Locale::default();
        assert!(DesktopEntry::parse("a", Path::new("/a"), "[Other]\nName=A", &locale).is_none());
        assert!(
            DesktopEntry::parse(
                "a",
                Path::new("/a"),
                "[Desktop Entry]\nType=Application",
                &locale
            )
            .is_none()
        );
    }

    #[test]
    fn executable_names() {
        assert_eq!(
            executable_name("/usr/bin/code --new %F").as_deref(),
            Some("code")
        );
        assert_eq!(
            executable_name("env GDK_BACKEND=x11 zoom %U").as_deref(),
            Some("zoom")
        );
        assert_eq!(
            executable_name(
                "/usr/bin/flatpak run --branch=stable --arch=x86_64 com.spotify.Client"
            )
            .as_deref(),
            Some("client")
        );
        assert_eq!(executable_name("%u"), None);
        assert_eq!(split_list("a;;b ;"), ["a", "b"]);
    }
}
