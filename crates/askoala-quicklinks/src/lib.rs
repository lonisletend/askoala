//! Built-in `quicklinks` command: a keyword opens a URL in the default
//! browser. Links appear in the root search through [`RootSource`]; the
//! command (`ql`) lists them and creates, edits and deletes them with forms.

pub mod favicon;
pub mod link;

use std::{
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, MutexGuard,
        atomic::{AtomicU64, Ordering},
    },
    time::SystemTime,
};

use askoala_core::{
    provider::{ActionOutcome, ArgumentMode, CommandInfo, FormOutcome, Provider, QueryContext},
    view::{
        Action, Detail, FieldValue, Form, FormField, FormValues, Icon, ListItem, ListView, Status,
        View,
    },
};
use askoala_launch::{RootEntry, RootSource};
use tracing::{info, warn};

pub use crate::link::Link;

pub const COMMAND_ID: &str = "quicklinks";
/// Prefix of item keys and form ids, shared with the root search.
const PREFIX: &str = "quicklink:";
const CREATE_ID: &str = "quicklink:create";
const CREATE_FORM: &str = "quicklink:create";
const EDIT_FORM: &str = "quicklink:edit:";
const DELETE_FORM: &str = "quicklink:delete:";
/// Separates a link id from a typed argument in item keys.
const ARGUMENT_SEPARATOR: char = '\u{1f}';
const GLYPH: &str = "↗";

/// Opens URLs in the default browser.
pub trait UriOpener: Send + Sync {
    /// # Errors
    ///
    /// Returns a message when the URI could not be opened.
    fn open(&self, uri: &str) -> Result<(), String>;
}

/// `gio open` in a systemd scope; works without the GNOME extension.
pub struct GioOpener;

impl UriOpener for GioOpener {
    fn open(&self, uri: &str) -> Result<(), String> {
        askoala_launch::launcher::open_uri(uri)
    }
}

struct State {
    links: Vec<Link>,
    modified: Option<SystemTime>,
    /// Problem with the file, shown at the top of the list.
    error: Option<String>,
}

pub struct QuickLinks {
    path: PathBuf,
    opener: Arc<dyn UriOpener>,
    favicons: Option<favicon::FaviconCache>,
    state: Mutex<State>,
    version: Arc<AtomicU64>,
    /// Result of the last change, shown once at the top of the list.
    notice: Mutex<Option<String>>,
}

impl QuickLinks {
    #[must_use]
    pub fn new(path: PathBuf, opener: Arc<dyn UriOpener>) -> Self {
        let quicklinks = Self {
            path,
            opener,
            favicons: None,
            state: Mutex::new(State {
                links: Vec::new(),
                modified: None,
                error: None,
            }),
            version: Arc::new(AtomicU64::new(0)),
            notice: Mutex::default(),
        };
        quicklinks.reload(true);
        quicklinks
    }

    /// Enables caching and background fetching of website favicons in `dir`.
    #[must_use]
    pub fn with_favicon_dir(mut self, dir: PathBuf) -> Self {
        self.favicons = Some(favicon::FaviconCache::new(dir));
        for link in self.links() {
            self.fetch_favicon(&link.url, false);
        }
        self
    }

    fn fetch_favicon(&self, url: &str, force: bool) {
        let Some(favicons) = &self.favicons else {
            return;
        };
        let version = Arc::clone(&self.version);
        favicons.fetch_async(
            url,
            force,
            Arc::new(move || {
                version.fetch_add(1, Ordering::AcqRel);
            }),
        );
    }

    fn icon_path(&self, link: &Link) -> Option<PathBuf> {
        self.favicons
            .as_ref()
            .and_then(|favicons| favicons.lookup(&link.url))
    }

    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Rereads the file when it changed on disk (hand edits).
    fn reload(&self, force: bool) {
        let modified = link::modified(&self.path);
        let mut state = self.lock();
        if !force && modified == state.modified {
            return;
        }
        state.modified = modified;
        match link::load(&self.path) {
            Ok(links) => {
                state.links = links;
                state.error = None;
            }
            Err(error) => {
                warn!(%error, "keeping the previous quicklinks");
                state.error = Some(error.to_string());
            }
        }
        self.version.fetch_add(1, Ordering::AcqRel);
    }

    #[must_use]
    pub fn links(&self) -> Vec<Link> {
        self.reload(false);
        self.lock().links.clone()
    }

    fn change(&self, edit: impl FnOnce(&mut Vec<Link>)) -> Result<(), String> {
        self.reload(false);
        let mut state = self.lock();
        if let Some(error) = &state.error {
            return Err(format!("Fix the file first: {error}"));
        }
        let mut links = state.links.clone();
        edit(&mut links);
        link::save(&self.path, &links).map_err(|error| error.to_string())?;
        state.links = links;
        state.modified = link::modified(&self.path);
        drop(state);
        self.version.fetch_add(1, Ordering::AcqRel);
        Ok(())
    }

    fn set_notice(&self, text: String) {
        if let Ok(mut notice) = self.notice.lock() {
            *notice = Some(text);
        }
    }

    fn find(&self, id: &str) -> Option<Link> {
        self.links().into_iter().find(|link| link.id == id)
    }

    fn open(&self, id: &str, argument: &str) -> ActionOutcome {
        let Some(link) = self.find(id) else {
            warn!(id, "unknown quicklink");
            return ActionOutcome::KeepOpen;
        };
        let uri = link.resolve(argument);
        // Checked again: the file may have been edited by hand.
        if let Err(error) = link::validate_url(&link.url) {
            warn!(%error, name = %link.name, "refusing to open quicklink");
            self.set_notice(format!("Cannot open {}: {error}", link.name));
            return ActionOutcome::Refresh;
        }
        match self.opener.open(&uri) {
            Ok(()) => {
                info!(name = %link.name, "opened quicklink");
                ActionOutcome::CloseWindow
            }
            Err(error) => {
                warn!(%error, "cannot open quicklink");
                self.set_notice(format!("Cannot open {}: {error}", link.name));
                ActionOutcome::Refresh
            }
        }
    }

    fn form(link: Option<&Link>) -> Form {
        let value = |pick: fn(&Link) -> &str| link.map(pick).unwrap_or_default().to_owned();
        Form {
            id: link.map_or_else(
                || CREATE_FORM.to_owned(),
                |link| format!("{EDIT_FORM}{}", link.id),
            ),
            title: if link.is_some() {
                "Edit Quicklink".to_owned()
            } else {
                "Create Quicklink".to_owned()
            },
            description: Some(
                "Open a URL by name or keyword from the search. Put {query} in the URL to \
                 search with what you type after the keyword, e.g. gh askoala."
                    .to_owned(),
            ),
            fields: vec![
                FormField::text("name", "Name", value(|link| &link.name))
                    .placeholder("GitHub Search")
                    .required(),
                FormField::text("keyword", "Keyword", value(|link| &link.keyword))
                    .placeholder("gh")
                    .info("Optional. One lowercase word typed in the search."),
                FormField::text("url", "URL", value(|link| &link.url))
                    .placeholder("https://github.com/search?q={query}")
                    .required()
                    .info("https://, http:// or mailto:. {query} is replaced by your text."),
            ],
            submit_title: if link.is_some() {
                "Save".to_owned()
            } else {
                "Create".to_owned()
            },
            destructive: false,
            ..Form::default()
        }
    }

    fn delete_form(link: &Link) -> Form {
        Form {
            id: format!("{DELETE_FORM}{}", link.id),
            title: format!("Delete “{}”?", link.name),
            description: Some(format!("{}\n\nThis cannot be undone.", link.url)),
            fields: Vec::new(),
            submit_title: "Delete".to_owned(),
            destructive: true,
            ..Form::default()
        }
    }

    fn actions(link: &Link, argument: Option<&str>) -> Vec<Action> {
        vec![
            Action::provider("open", "Open Link"),
            Action::copy(link.resolve(argument.unwrap_or_default())),
            Action::form("edit", "Edit Quicklink", Self::form(Some(link))),
            Action::provider("refresh-icon", "Refresh Icon"),
            Action::form("delete", "Delete Quicklink", Self::delete_form(link)),
        ]
    }

    fn subtitle(link: &Link) -> String {
        if link.keyword.is_empty() {
            link.url.clone()
        } else if link.takes_argument() {
            format!("{} <text>  ·  {}", link.keyword, link.url)
        } else {
            format!("{}  ·  {}", link.keyword, link.url)
        }
    }

    fn list_item(&self, link: &Link) -> ListItem {
        let icon = self
            .icon_path(link)
            .map_or_else(|| Icon::Glyph(GLYPH.to_owned()), Icon::File);
        ListItem {
            id: item_key(&link.id, None),
            title: link.name.clone(),
            subtitle: Some(Self::subtitle(link)),
            icon: Some(icon),
            accessories: (!link.keyword.is_empty())
                .then(|| link.keyword.clone())
                .into_iter()
                .collect(),
            detail: Some(Detail {
                image: None,
                body: link.url.clone(),
                metadata: vec![
                    ("Name".to_owned(), link.name.clone()),
                    (
                        "Keyword".to_owned(),
                        if link.keyword.is_empty() {
                            "none".to_owned()
                        } else {
                            link.keyword.clone()
                        },
                    ),
                    (
                        "Argument".to_owned(),
                        if link.takes_argument() { "yes" } else { "no" }.to_owned(),
                    ),
                ],
            }),
            actions: Self::actions(link, None),
        }
    }

    fn validate(values: &FormValues) -> Result<Link, FormOutcome> {
        let text = |id: &str| {
            values
                .get(id)
                .map(FieldValue::as_text)
                .unwrap_or_default()
                .trim()
                .to_owned()
        };
        let link = Link {
            id: String::new(),
            name: text("name"),
            keyword: text("keyword"),
            url: text("url"),
        };
        if link.name.is_empty() {
            return Err(FormOutcome::error("name", "Name is required"));
        }
        if let Err(message) = link::validate_keyword(&link.keyword) {
            return Err(FormOutcome::error("keyword", message));
        }
        if let Err(message) = link::validate_url(&link.url) {
            return Err(FormOutcome::error("url", message));
        }
        Ok(link)
    }
}

fn item_key(id: &str, argument: Option<&str>) -> String {
    match argument {
        Some(argument) => format!("{PREFIX}{id}{ARGUMENT_SEPARATOR}{argument}"),
        None => format!("{PREFIX}{id}"),
    }
}

/// `quicklink:<id>[\u{1f}<argument>]` → (id, argument).
fn parse_key(key: &str) -> Option<(&str, &str)> {
    let rest = key.strip_prefix(PREFIX)?;
    Some(rest.split_once(ARGUMENT_SEPARATOR).unwrap_or((rest, "")))
}

impl Provider for QuickLinks {
    fn info(&self) -> CommandInfo {
        CommandInfo {
            id: COMMAND_ID.to_owned(),
            name: "Quicklinks".to_owned(),
            description: "Open, create and edit links to websites".to_owned(),
            aliases: vec!["ql".to_owned()],
            argument_mode: ArgumentMode::Optional,
            icon: Some(Icon::Glyph(GLYPH.to_owned())),
        }
    }

    fn query(&self, query: &str, cx: &QueryContext) {
        let links = self.links();
        let filter = query.trim().to_lowercase();
        let mut items = Vec::new();
        if let Some(notice) = self.notice.lock().ok().and_then(|mut notice| notice.take()) {
            items.push(ListItem {
                id: "notice".to_owned(),
                title: notice,
                icon: Some(Icon::Glyph("✓".to_owned())),
                ..ListItem::default()
            });
        }
        if let Some(error) = self.lock().error.clone() {
            items.push(ListItem {
                id: "error".to_owned(),
                title: "quicklinks.toml has an error".to_owned(),
                subtitle: Some(error.clone()),
                icon: Some(Icon::Glyph("!".to_owned())),
                detail: Some(Detail {
                    image: None,
                    body: format!(
                        "{error}\n\nThe last valid links stay in use until the file is fixed."
                    ),
                    metadata: vec![("File".to_owned(), self.path.display().to_string())],
                }),
                actions: vec![Action::copy(self.path.display().to_string())],
                ..ListItem::default()
            });
        }
        let mut create = Self::form(None);
        // Typing a URL prefills it.
        if link::validate_url(query.trim()).is_ok()
            && let Some(url) = create.fields.iter_mut().find(|field| field.id == "url")
        {
            url.kind = askoala_core::view::FieldKind::Text {
                value: query.trim().to_owned(),
                placeholder: String::new(),
            };
        }
        items.push(ListItem {
            id: CREATE_ID.to_owned(),
            title: "Create Quicklink".to_owned(),
            subtitle: Some(format!("Saved in {}", self.path.display())),
            icon: Some(Icon::Glyph("+".to_owned())),
            actions: vec![Action::form("create", "Create Quicklink", create)],
            ..ListItem::default()
        });
        items.extend(
            links
                .iter()
                .filter(|link| {
                    filter.is_empty()
                        || link.name.to_lowercase().contains(&filter)
                        || link.keyword.contains(&filter)
                        || link.url.to_lowercase().contains(&filter)
                })
                .map(|link| self.list_item(link)),
        );
        cx.send(
            Some(View::List(ListView {
                items,
                empty_text: None,
                show_detail: true,
            })),
            Status::Ready,
        );
    }

    fn invoke(&self, item_id: &str, action_id: &str) -> ActionOutcome {
        match (parse_key(item_id), action_id) {
            (Some((id, argument)), "open") => self.open(id, argument),
            (Some((id, _)), "refresh-icon") => {
                if let Some(link) = self.find(id) {
                    self.fetch_favicon(&link.url, true);
                    self.set_notice(format!("Refreshing icon for “{}”", link.name));
                    ActionOutcome::Refresh
                } else {
                    ActionOutcome::KeepOpen
                }
            }
            _ => ActionOutcome::KeepOpen,
        }
    }

    fn submit(&self, form_id: &str, values: &FormValues) -> FormOutcome {
        if let Some(id) = form_id.strip_prefix(DELETE_FORM) {
            let name = self.find(id).map(|link| link.name).unwrap_or_default();
            return match self.change(|links| links.retain(|link| link.id != id)) {
                Ok(()) => {
                    self.set_notice(format!("Deleted “{name}”"));
                    FormOutcome::done(ActionOutcome::Refresh)
                }
                Err(error) => FormOutcome::error("", error),
            };
        }
        let mut link = match Self::validate(values) {
            Ok(link) => link,
            Err(outcome) => return outcome,
        };
        let editing = form_id.strip_prefix(EDIT_FORM).map(str::to_owned);
        if editing.is_none() && form_id != CREATE_FORM {
            return FormOutcome::error("", "Unknown form");
        }
        let name = link.name.clone();
        let url = link.url.clone();
        let result = self.change(|links| {
            link.id = editing.clone().unwrap_or_else(|| link::new_id(links));
            // An edited link keeps its place; a vanished one is re-added.
            if let Some(existing) = links.iter_mut().find(|existing| existing.id == link.id) {
                *existing = link;
            } else {
                links.push(link);
            }
        });
        match result {
            Ok(()) => {
                self.fetch_favicon(&url, editing.is_some());
                self.set_notice(if editing.is_some() {
                    format!("Saved “{name}”")
                } else {
                    format!("Created “{name}”")
                });
                FormOutcome::done(ActionOutcome::Refresh)
            }
            Err(error) => FormOutcome::error("", error),
        }
    }
}

impl RootSource for QuickLinks {
    fn prefix(&self) -> &str {
        PREFIX
    }

    fn version(&self) -> u64 {
        self.reload(false);
        self.version.load(Ordering::Acquire)
    }

    fn entries(&self) -> Vec<RootEntry> {
        self.links()
            .iter()
            .map(|link| RootEntry {
                key: item_key(&link.id, None),
                name: link.name.clone(),
                subtitle: Some(Self::subtitle(link)),
                icon: self.icon_path(link),
                glyph: Some(GLYPH.to_owned()),
                terms: [
                    link.keyword.clone(),
                    link::host(&link.url).unwrap_or_default().to_owned(),
                ]
                .into_iter()
                .filter(|term| !term.is_empty())
                .collect(),
                accessory: "Quicklink".to_owned(),
                actions: Self::actions(link, None),
            })
            .collect()
    }

    /// `gh askoala` → "GitHub Search: askoala" for links whose keyword is
    /// `gh` and whose URL takes an argument.
    fn argument_entries(&self, input: &str) -> Vec<RootEntry> {
        let Some((keyword, argument)) = input.trim_start().split_once(char::is_whitespace) else {
            return Vec::new();
        };
        let argument = argument.trim();
        if argument.is_empty() {
            return Vec::new();
        }
        self.links()
            .iter()
            .filter(|link| link.keyword == keyword && link.takes_argument())
            .map(|link| RootEntry {
                key: item_key(&link.id, Some(argument)),
                name: format!("{}: {argument}", link.name),
                subtitle: Some(link.resolve(argument)),
                icon: self.icon_path(link),
                glyph: Some(GLYPH.to_owned()),
                terms: Vec::new(),
                accessory: "Quicklink".to_owned(),
                actions: Self::actions(link, Some(argument)),
            })
            .collect()
    }

    fn invoke(&self, key: &str, action_id: &str) -> ActionOutcome {
        Provider::invoke(self, key, action_id)
    }

    fn usage_key(&self, key: &str) -> String {
        parse_key(key).map_or_else(|| key.to_owned(), |(id, _)| item_key(id, None))
    }

    fn submit(&self, form_id: &str, values: &FormValues) -> FormOutcome {
        Provider::submit(self, form_id, values)
    }
}
