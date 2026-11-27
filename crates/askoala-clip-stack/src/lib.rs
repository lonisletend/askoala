//! Built-in `clip-stack` command: text clipboard history with paste back
//! into the previous window (`docs/design.md` section 8.2).
//!
//! Copies arrive through [`ClipStack::record`], fed by the GNOME
//! extension's `clipboard-v1`. Without it the history stays readable but
//! does not grow, and pasting falls back to copying.

pub mod history;

use std::{
    fmt::Write as _,
    path::Path,
    sync::{
        Arc, Mutex, RwLock,
        atomic::{AtomicBool, Ordering},
    },
    time::{SystemTime, UNIX_EPOCH},
};

use askoala_core::{
    provider::{ActionOutcome, ArgumentMode, CommandInfo, Provider, QueryContext},
    view::{Action, Detail, Icon, ListItem, ListView, Status, View},
};
use tracing::{info, warn};

pub use crate::history::{Clip, ClipKind, History, Limits, MAX_IMAGE_BYTES};

pub const COMMAND_ID: &str = "clip-stack";
const CLIP_PREFIX: &str = "clip:";
const STATUS_ID: &str = "status";
/// Longer text is cut in the detail pane; actions still use all of it.
const DETAIL_CHARS: usize = 8_000;
const TITLE_CHARS: usize = 120;

/// Pastes into the window that was active before Askoala.
pub trait Paster: Send + Sync {
    /// Name of the app a paste would go to; `None` when pasting is not
    /// possible and the command should offer copying instead.
    fn target(&self) -> Option<String>;

    /// Returns `Ok(true)` when the paste was sent, `Ok(false)` when the text
    /// was only put on the clipboard.
    ///
    /// # Errors
    ///
    /// Returns a message when the desktop shell call failed.
    fn paste(&self, text: &str) -> Result<bool, String>;

    /// Puts image `data` on the clipboard without pasting.
    ///
    /// # Errors
    ///
    /// Returns a message when the desktop shell call failed.
    fn copy_image(&self, _mime: &str, _data: &[u8]) -> Result<(), String> {
        Err("image clipboard requires the GNOME extension with clipboard-image-v1".to_owned())
    }

    /// Puts image `data` on the clipboard and pastes it into the previous
    /// window. Returns `Ok(true)` when pasted, `Ok(false)` when only copied.
    ///
    /// # Errors
    ///
    /// Returns a message when the desktop shell call failed.
    fn paste_image(&self, _mime: &str, _data: &[u8]) -> Result<bool, String> {
        Err("image clipboard requires the GNOME extension with clipboard-image-v1".to_owned())
    }
}

#[derive(Clone, Debug)]
pub struct ClipConfig {
    /// Store new copies; off keeps the history readable.
    pub record: bool,
    pub limits: Limits,
    /// Drop copies a password manager marked as secret.
    pub skip_secrets: bool,
    /// Desktop ids (with or without `.desktop`) whose copies are ignored.
    pub exclude_apps: Vec<String>,
}

/// Why a copy was not stored.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Recorded {
    Stored,
    Paused,
    Secret,
    Excluded,
    /// Empty, too large or the history is unavailable.
    Skipped,
}

pub struct ClipStack {
    history: Option<History>,
    config: RwLock<ClipConfig>,
    paster: Option<Arc<dyn Paster>>,
    /// A clipboard backend currently feeds `record`.
    watching: AtomicBool,
    notice: Mutex<Option<String>>,
    /// "Clear History" waits for confirmation.
    clear_armed: AtomicBool,
}

#[must_use]
pub fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| {
            i64::try_from(elapsed.as_secs()).unwrap_or(i64::MAX)
        })
}

impl ClipStack {
    /// Opens the history at `path`. Failures are logged; the command then
    /// reports the error instead of results.
    #[must_use]
    pub fn new(path: &Path, config: ClipConfig) -> Self {
        let history = match History::open(path, config.limits) {
            Ok(history) => {
                if let Err(error) = history.prune(now()) {
                    warn!(%error, "cannot prune clipboard history");
                }
                Some(history)
            }
            Err(error) => {
                warn!(path = %path.display(), %error, "clipboard history unavailable");
                None
            }
        };
        Self::with_history(history, config)
    }

    #[must_use]
    pub fn with_history(history: Option<History>, config: ClipConfig) -> Self {
        Self {
            history,
            config: RwLock::new(config),
            paster: None,
            watching: AtomicBool::new(false),
            notice: Mutex::default(),
            clear_armed: AtomicBool::new(false),
        }
    }

    #[must_use]
    pub fn with_paster(mut self, paster: Arc<dyn Paster>) -> Self {
        self.paster = Some(paster);
        self
    }

    fn config(&self) -> ClipConfig {
        self.config
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// Applies changed settings at once.
    pub fn set_config(&self, config: ClipConfig) {
        if let Some(history) = &self.history {
            history.set_limits(config.limits);
            if let Err(error) = history.prune(now()) {
                warn!(%error, "cannot prune clipboard history");
            }
        }
        *self
            .config
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = config;
    }

    /// Whether copies are currently being reported; shown when the history
    /// is empty so the user knows why.
    pub fn set_watching(&self, watching: bool) {
        self.watching.store(watching, Ordering::Release);
    }

    #[must_use]
    pub fn is_watching(&self) -> bool {
        self.watching.load(Ordering::Acquire)
    }

    /// Stores one text copy unless paused, secret, excluded or invalid.
    pub fn record(&self, text: &str, source_app: &str, secret: bool) -> Recorded {
        let Some((history, source_app)) = self.check_record(source_app, secret) else {
            return self.rejection_reason(source_app, secret);
        };
        match history.record(text, source_app, now()) {
            Ok(true) => Recorded::Stored,
            Ok(false) => Recorded::Skipped,
            Err(error) => {
                warn!(%error, "cannot store clipboard entry");
                Recorded::Skipped
            }
        }
    }

    /// Stores one image copy unless paused, secret, excluded or invalid.
    pub fn record_image(
        &self,
        mime: &str,
        data: &[u8],
        source_app: &str,
        secret: bool,
    ) -> Recorded {
        let Some((history, source_app)) = self.check_record(source_app, secret) else {
            return self.rejection_reason(source_app, secret);
        };
        match history.record_image(mime, data, source_app, now()) {
            Ok(true) => Recorded::Stored,
            Ok(false) => Recorded::Skipped,
            Err(error) => {
                warn!(%error, "cannot store clipboard image");
                Recorded::Skipped
            }
        }
    }

    fn check_record<'a>(&self, source_app: &'a str, secret: bool) -> Option<(&History, &'a str)> {
        let history = self.history.as_ref()?;
        let config = self.config();
        if history.paused() || !config.record || (secret && config.skip_secrets) {
            return None;
        }
        // GNOME names windows without a desktop file `window:<n>`; that
        // identifies nothing once the window is gone.
        let source_app = if source_app.starts_with("window:") {
            ""
        } else {
            source_app
        };
        let bare = source_app.strip_suffix(".desktop").unwrap_or(source_app);
        if !bare.is_empty()
            && config
                .exclude_apps
                .iter()
                .any(|app| app.strip_suffix(".desktop").unwrap_or(app) == bare)
        {
            return None;
        }
        Some((history, source_app))
    }

    fn rejection_reason(&self, source_app: &str, secret: bool) -> Recorded {
        let Some(history) = &self.history else {
            return Recorded::Skipped;
        };
        let config = self.config();
        if history.paused() || !config.record {
            return Recorded::Paused;
        }
        if secret && config.skip_secrets {
            return Recorded::Secret;
        }
        let source_app = if source_app.starts_with("window:") {
            ""
        } else {
            source_app
        };
        let bare = source_app.strip_suffix(".desktop").unwrap_or(source_app);
        if !bare.is_empty()
            && config
                .exclude_apps
                .iter()
                .any(|app| app.strip_suffix(".desktop").unwrap_or(app) == bare)
        {
            return Recorded::Excluded;
        }
        Recorded::Skipped
    }

    fn set_notice(&self, text: impl Into<String>) {
        if let Ok(mut notice) = self.notice.lock() {
            *notice = Some(text.into());
        }
    }

    fn take_notice(&self) -> Option<String> {
        self.notice.lock().ok().and_then(|mut notice| notice.take())
    }

    fn status_item(&self, history: &History, count: usize) -> Option<ListItem> {
        let notice = self.take_notice();
        let armed = self.clear_armed.load(Ordering::Acquire);
        let paused = history.paused();
        let (title, subtitle, actions) = if armed {
            (
                format!("Delete all {count} entries?"),
                "Enter deletes the whole history; Escape keeps it".to_owned(),
                vec![
                    Action::provider("confirm-clear", "Delete All History"),
                    Action::provider("cancel-clear", "Keep History"),
                ],
            )
        } else if paused {
            (
                notice.unwrap_or_else(|| "History is paused".to_owned()),
                "New copies are not recorded".to_owned(),
                vec![Action::provider("resume", "Resume History")],
            )
        } else {
            (notice?, String::new(), Vec::new())
        };
        Some(ListItem {
            id: STATUS_ID.to_owned(),
            title,
            subtitle: Some(subtitle).filter(|text| !text.is_empty()),
            icon: Some(Icon::Glyph(if armed { "!" } else { "⏸" }.to_owned())),
            accessories: vec![if paused { "Paused" } else { "History" }.to_owned()],
            actions,
            ..ListItem::default()
        })
    }

    fn clip_item(clip: &Clip, target: Option<&str>, paused: bool, now: i64) -> ListItem {
        match &clip.kind {
            ClipKind::Text => Self::text_clip_item(clip, target, paused, now),
            ClipKind::Image {
                mime,
                path,
                width,
                height,
                byte_size,
            } => Self::image_clip_item(
                clip, mime, path, *width, *height, *byte_size, target, paused, now,
            ),
        }
    }

    fn text_clip_item(clip: &Clip, target: Option<&str>, paused: bool, now: i64) -> ListItem {
        let first_line = clip
            .text
            .lines()
            .map(str::trim)
            .find(|line| !line.is_empty())
            .unwrap_or_default();
        let mut title: String = first_line.chars().take(TITLE_CHARS).collect();
        if first_line.chars().count() > TITLE_CHARS || clip.text.trim().lines().count() > 1 {
            title.push('…');
        }
        let characters = clip.text.chars().count();
        let mut body: String = clip.text.chars().take(DETAIL_CHARS).collect();
        if characters > DETAIL_CHARS {
            let _ = write!(
                body,
                "

… {} more characters",
                characters - DETAIL_CHARS
            );
        }
        let source = source_name(&clip.source_app);
        let mut actions = Vec::new();
        if let Some(target) = target {
            actions.push(Action::provider("paste", format!("Paste to {target}")));
        }
        actions.push(Action::copy(clip.text.clone()));
        actions.push(Action::provider("delete", "Delete Entry"));
        actions.push(if paused {
            Action::provider("resume", "Resume History")
        } else {
            Action::provider("pause", "Pause History")
        });
        actions.push(Action::provider("clear", "Clear History…"));
        ListItem {
            id: format!("{CLIP_PREFIX}{}", clip.id),
            title,
            subtitle: Some(match &source {
                Some(source) => format!("{source} · {}", ago(now - clip.last_copied)),
                None => ago(now - clip.last_copied),
            }),
            icon: Some(Icon::Glyph("¶".to_owned())),
            accessories: (clip.copies > 1)
                .then(|| format!("×{}", clip.copies))
                .into_iter()
                .collect(),
            detail: Some(Detail {
                body,
                image: None,
                metadata: vec![
                    ("Characters".to_owned(), characters.to_string()),
                    ("Lines".to_owned(), clip.text.lines().count().to_string()),
                    ("Copied".to_owned(), format!("{} times", clip.copies)),
                    (
                        "Source".to_owned(),
                        source.unwrap_or_else(|| "unknown".to_owned()),
                    ),
                    ("First copied".to_owned(), ago(now - clip.first_copied)),
                    ("Last copied".to_owned(), ago(now - clip.last_copied)),
                ],
            }),
            actions,
        }
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "internal helper for image clip metadata"
    )]
    fn image_clip_item(
        clip: &Clip,
        mime: &str,
        path: &Path,
        width: u32,
        height: u32,
        byte_size: usize,
        target: Option<&str>,
        paused: bool,
        now: i64,
    ) -> ListItem {
        let format = image_format_label(mime);
        let title = if width > 0 && height > 0 {
            format!("Image ({width}×{height})")
        } else {
            format!("Image ({format})")
        };
        let source = source_name(&clip.source_app);
        let mut actions = Vec::new();
        if let Some(target) = target {
            actions.push(Action::provider("paste", format!("Paste to {target}")));
        }
        actions.push(Action::provider("copy-image", "Copy Image"));
        actions.push(Action::provider("delete", "Delete Entry"));
        actions.push(if paused {
            Action::provider("resume", "Resume History")
        } else {
            Action::provider("pause", "Pause History")
        });
        actions.push(Action::provider("clear", "Clear History…"));
        let mut accessories = vec![format.to_owned()];
        if clip.copies > 1 {
            accessories.push(format!("×{}", clip.copies));
        }
        let mut metadata = vec![("Format".to_owned(), format.to_owned())];
        if width > 0 && height > 0 {
            metadata.push(("Dimensions".to_owned(), format!("{width} × {height}")));
        }
        metadata.extend([
            ("Size".to_owned(), format_bytes(byte_size)),
            ("Copied".to_owned(), format!("{} times", clip.copies)),
            (
                "Source".to_owned(),
                source.clone().unwrap_or_else(|| "unknown".to_owned()),
            ),
            ("First copied".to_owned(), ago(now - clip.first_copied)),
            ("Last copied".to_owned(), ago(now - clip.last_copied)),
        ]);
        ListItem {
            id: format!("{CLIP_PREFIX}{}", clip.id),
            title,
            subtitle: Some(match &source {
                Some(source) => format!("{source} · {}", ago(now - clip.last_copied)),
                None => ago(now - clip.last_copied),
            }),
            icon: Some(Icon::File(path.to_path_buf())),
            accessories,
            detail: Some(Detail {
                body: String::new(),
                image: Some(path.to_path_buf()),
                metadata,
            }),
            actions,
        }
    }

    fn act(&self, history: &History, item_id: &str, action_id: &str) -> ActionOutcome {
        if action_id != "confirm-clear" {
            self.clear_armed.store(false, Ordering::Release);
        }
        let result = match action_id {
            "pause" => history.set_paused(true).map(|()| "Paused history"),
            "resume" => history.set_paused(false).map(|()| "Resumed history"),
            "clear" => {
                self.clear_armed.store(true, Ordering::Release);
                return ActionOutcome::Refresh;
            }
            "cancel-clear" => return ActionOutcome::Refresh,
            "confirm-clear" => {
                self.clear_armed.store(false, Ordering::Release);
                history.clear().map(|()| "Deleted all history")
            }
            "delete" => match clip_id(item_id) {
                Some(id) => history.delete(id).map(|()| "Deleted the entry"),
                None => return ActionOutcome::KeepOpen,
            },
            "paste" => return self.paste(history, item_id),
            "copy-image" => return self.copy_image(history, item_id),
            _ => return ActionOutcome::KeepOpen,
        };
        match result {
            Ok(message) => {
                info!(message, "clipboard history changed");
                self.set_notice(message);
            }
            Err(error) => self.set_notice(format!("Failed: {error}")),
        }
        ActionOutcome::Refresh
    }

    fn paste(&self, history: &History, item_id: &str) -> ActionOutcome {
        let Some(clip) = clip_id(item_id).and_then(|id| history.get_clip(id).ok().flatten()) else {
            return ActionOutcome::KeepOpen;
        };
        let Some(paster) = &self.paster else {
            return ActionOutcome::KeepOpen;
        };
        let result = match &clip.kind {
            ClipKind::Text => paster.paste(&clip.text),
            ClipKind::Image { mime, path, .. } => match std::fs::read(path) {
                Ok(data) => paster.paste_image(mime, &data),
                Err(error) => Err(format!("cannot read stored image: {error}")),
            },
        };
        match result {
            Ok(true) => ActionOutcome::CloseWindow,
            Ok(false) => {
                info!("no window to paste into; the entry was copied");
                ActionOutcome::CloseWindow
            }
            Err(error) => {
                warn!(%error, "paste failed");
                self.set_notice(format!("Paste failed: {error}. Use Copy instead."));
                ActionOutcome::Refresh
            }
        }
    }

    fn copy_image(&self, history: &History, item_id: &str) -> ActionOutcome {
        let Some(clip) = clip_id(item_id).and_then(|id| history.get_clip(id).ok().flatten()) else {
            return ActionOutcome::KeepOpen;
        };
        let ClipKind::Image { mime, path, .. } = &clip.kind else {
            return ActionOutcome::KeepOpen;
        };
        let Some(paster) = &self.paster else {
            return ActionOutcome::KeepOpen;
        };
        let result = match std::fs::read(path) {
            Ok(data) => paster.copy_image(mime, &data),
            Err(error) => Err(format!("cannot read stored image: {error}")),
        };
        match result {
            Ok(()) => ActionOutcome::CloseWindow,
            Err(error) => {
                warn!(%error, "copy image failed");
                self.set_notice(format!("Copy failed: {error}"));
                ActionOutcome::Refresh
            }
        }
    }
}

impl Provider for ClipStack {
    fn info(&self) -> CommandInfo {
        CommandInfo {
            id: COMMAND_ID.to_owned(),
            name: "Clipboard History".to_owned(),
            description: "Search, paste and manage copied text and images".to_owned(),
            aliases: vec!["clip".to_owned()],
            argument_mode: ArgumentMode::Optional,
            icon: Some(Icon::Glyph("⧉".to_owned())),
        }
    }

    fn query(&self, query: &str, cx: &QueryContext) {
        let Some(history) = &self.history else {
            cx.send(
                None,
                Status::Error("The clipboard history database is unavailable".to_owned()),
            );
            return;
        };
        let clips = match history.all() {
            Ok(clips) => clips,
            Err(error) => {
                cx.send(None, Status::Error(format!("Cannot read history: {error}")));
                return;
            }
        };
        let terms: Vec<String> = query.split_whitespace().map(str::to_lowercase).collect();
        let target = self.paster.as_ref().and_then(|paster| paster.target());
        let paused = history.paused();
        let now = now();
        let mut items: Vec<ListItem> = self.status_item(history, clips.len()).into_iter().collect();
        items.extend(
            clips
                .iter()
                .filter(|clip| matches_query(clip, &terms))
                .map(|clip| Self::clip_item(clip, target.as_deref(), paused, now)),
        );
        let empty_text = if !terms.is_empty() {
            format!("No clipboard entry matches “{}”", query.trim())
        } else if self.watching.load(Ordering::Acquire) {
            "Nothing copied yet. Copy text or an image and it shows up here.".to_owned()
        } else {
            "Clipboard history needs the Askoala GNOME extension with clipboard-v1; \
             copies are not recorded right now."
                .to_owned()
        };
        cx.send(
            Some(View::List(ListView {
                items,
                empty_text: Some(empty_text),
                show_detail: true,
            })),
            Status::Ready,
        );
    }

    fn invoke(&self, item_id: &str, action_id: &str) -> ActionOutcome {
        match &self.history {
            Some(history) => self.act(history, item_id, action_id),
            None => ActionOutcome::KeepOpen,
        }
    }
}

fn clip_id(item_id: &str) -> Option<i64> {
    item_id.strip_prefix(CLIP_PREFIX)?.parse().ok()
}

fn matches_query(clip: &Clip, terms: &[String]) -> bool {
    if terms.is_empty() {
        return true;
    }
    let haystack = match &clip.kind {
        ClipKind::Text => clip.text.to_lowercase(),
        ClipKind::Image {
            mime,
            width,
            height,
            ..
        } => format!(
            "image {} {width}x{height} {}",
            image_format_label(mime).to_lowercase(),
            clip.source_app.to_lowercase()
        ),
    };
    terms.iter().all(|term| haystack.contains(term.as_str()))
}

fn image_format_label(mime: &str) -> &'static str {
    match mime {
        "image/png" => "PNG",
        "image/jpeg" => "JPEG",
        "image/webp" => "WebP",
        _ => "Image",
    }
}

fn format_bytes(bytes: usize) -> String {
    const KIB: usize = 1024;
    const MIB: usize = 1024 * 1024;
    if bytes >= MIB {
        let tenths = (bytes * 10) / MIB;
        format!("{}.{} MiB", tenths / 10, tenths % 10)
    } else if bytes >= KIB {
        format!("{} KiB", bytes.div_ceil(KIB))
    } else {
        format!("{bytes} B")
    }
}

/// `org.gnome.TextEditor.desktop` → `TextEditor`; empty → `None`.
fn source_name(source_app: &str) -> Option<String> {
    let bare = source_app.strip_suffix(".desktop").unwrap_or(source_app);
    let name = bare.rsplit('.').next().unwrap_or(bare);
    (!name.is_empty()).then(|| name.to_owned())
}

fn ago(seconds: i64) -> String {
    let seconds = seconds.max(0);
    match seconds {
        0..60 => "just now".to_owned(),
        60..3600 => format!("{} min ago", seconds / 60),
        3600..86_400 => format!("{} h ago", seconds / 3600),
        _ => format!("{} d ago", seconds / 86_400),
    }
}

#[cfg(test)]
mod tests {
    use super::source_name;

    #[test]
    fn names_sources_by_their_last_id_segment() {
        assert_eq!(
            source_name("org.gnome.TextEditor.desktop").as_deref(),
            Some("TextEditor")
        );
        assert_eq!(source_name("firefox").as_deref(), Some("firefox"));
        assert_eq!(source_name(""), None);
    }
}
