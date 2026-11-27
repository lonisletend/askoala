//! Which theme the launcher draws with, and the built-in `themes` command
//! (`docs/design.md` section 5.4).

use std::{
    path::PathBuf,
    sync::{
        Arc, Mutex, MutexGuard,
        atomic::{AtomicBool, AtomicU8, Ordering},
    },
};

use askoala_core::{
    AppConfig, AppPaths,
    provider::{ActionOutcome, ArgumentMode, CommandInfo, Provider, QueryContext},
    view::{Action, Detail, Icon, ListItem, ListView, Status, View},
};
use askoala_ui::theme::{self, Theme};
use tracing::{info, warn};

pub(crate) const COMMAND_ID: &str = "themes";

/// The configured theme plus the GNOME settings it depends on.
pub(crate) struct ThemeState {
    paths: AppPaths,
    dir: PathBuf,
    configured: Mutex<String>,
    opacity: AtomicU8,
    prefers_dark: AtomicBool,
    high_contrast: AtomicBool,
    /// Why the configured theme could not be used.
    error: Mutex<Option<String>>,
    /// Asks the UI thread to redraw open windows.
    on_change: Box<dyn Fn() + Send + Sync>,
}

impl ThemeState {
    pub(crate) fn new(
        paths: &AppPaths,
        configured: &str,
        opacity: u8,
        on_change: impl Fn() + Send + Sync + 'static,
    ) -> Arc<Self> {
        let state = Arc::new(Self {
            dir: paths.config_dir.join("themes"),
            paths: paths.clone(),
            configured: Mutex::new(configured.to_owned()),
            opacity: AtomicU8::new(opacity.clamp(30, 100)),
            prefers_dark: AtomicBool::new(true),
            high_contrast: AtomicBool::new(false),
            error: Mutex::default(),
            on_change: Box::new(on_change),
        });
        state.apply();
        state
    }

    fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
        mutex
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub(crate) fn configured(&self) -> String {
        Self::lock(&self.configured).clone()
    }

    pub(crate) fn error(&self) -> Option<String> {
        Self::lock(&self.error).clone()
    }

    /// Resolves and activates the theme. Cheap enough to run on every
    /// show, which picks up edits to custom theme files.
    pub(crate) fn apply(&self) {
        let (mut resolved, error) = theme::resolve(
            &self.configured(),
            self.prefers_dark.load(Ordering::Acquire),
            &self.dir,
        );
        let opacity = f32::from(self.opacity.load(Ordering::Acquire).clamp(30, 100)) / 100.0;
        resolved = resolved.with_opacity(opacity);
        if self.high_contrast.load(Ordering::Acquire) {
            resolved = resolved.with_high_contrast();
        }
        let changed = *theme::active() != resolved;
        if let Some(error) = &error
            && self.error().as_ref() != Some(error)
        {
            warn!(%error, "theme unavailable; using a fallback");
        }
        *Self::lock(&self.error) = error;
        if changed {
            info!(theme = %resolved.name, dark = resolved.dark, "theme applied");
            theme::set_active(resolved);
            (self.on_change)();
        }
    }

    pub(crate) fn set_prefers_dark(&self, dark: bool) {
        self.prefers_dark.store(dark, Ordering::Release);
        self.apply();
    }

    pub(crate) fn set_high_contrast(&self, enabled: bool) {
        self.high_contrast.store(enabled, Ordering::Release);
        self.apply();
    }

    /// Follows a changed `config.toml`.
    pub(crate) fn set_configured(&self, name: &str) {
        if self.configured() != name {
            name.clone_into(&mut Self::lock(&self.configured));
        }
        self.apply();
    }

    /// Updates panel opacity (percentage `30..=100`) and redraws.
    pub(crate) fn set_opacity(&self, opacity: u8) {
        self.opacity
            .store(opacity.clamp(30, 100), Ordering::Release);
        self.apply();
    }

    /// Switches theme and saves the choice in config.toml.
    fn select(&self, name: &str) -> Result<(), String> {
        AppConfig::set_theme(&self.paths, name).map_err(|error| error.to_string())?;
        name.clone_into(&mut Self::lock(&self.configured));
        self.apply();
        Ok(())
    }

    /// Writes a commented starter file based on `base`; returns its name.
    fn create_custom(&self, base: &Theme) -> Result<String, String> {
        std::fs::create_dir_all(&self.dir).map_err(|error| error.to_string())?;
        let stem = format!("my-{}", if base.dark { "dark" } else { "light" });
        let name = (0..100)
            .map(|n| {
                if n == 0 {
                    stem.clone()
                } else {
                    format!("{stem}-{n}")
                }
            })
            .find(|name| !theme::custom_path(&self.dir, name).exists())
            .ok_or_else(|| format!("too many {stem} themes in {}", self.dir.display()))?;
        std::fs::write(theme::custom_path(&self.dir, &name), theme::template(base))
            .map_err(|error| error.to_string())?;
        Ok(name)
    }
}

pub(crate) struct ThemesProvider {
    state: Arc<ThemeState>,
    notice: Mutex<Option<String>>,
}

impl ThemesProvider {
    pub(crate) fn new(state: Arc<ThemeState>) -> Self {
        Self {
            state,
            notice: Mutex::default(),
        }
    }

    fn set_notice(&self, text: String) {
        *ThemeState::lock(&self.notice) = Some(text);
    }

    fn item(&self, name: &str, subtitle: String, detail: Detail, error: Option<&str>) -> ListItem {
        let active = self.state.configured() == name;
        let mut actions = vec![Action::provider("apply", "Use Theme")];
        if name == "dark" || name == "light" {
            actions.push(Action::provider(
                "customize",
                "Create Custom Theme from This",
            ));
        } else if name != "system" {
            actions.push(Action::copy(
                theme::custom_path(&self.state.dir, name)
                    .display()
                    .to_string(),
            ));
        }
        ListItem {
            id: format!("theme:{name}"),
            title: title(name),
            subtitle: Some(error.map_or(subtitle, |error| format!("Error: {error}"))),
            icon: Some(Icon::Glyph(
                if error.is_some() { "!" } else { "◐" }.to_owned(),
            )),
            accessories: active.then(|| "Active".to_owned()).into_iter().collect(),
            detail: Some(detail),
            actions,
        }
    }
}

fn title(name: &str) -> String {
    match name {
        "system" => "System".to_owned(),
        "dark" => "Dark".to_owned(),
        "light" => "Light".to_owned(),
        custom => custom.to_owned(),
    }
}

fn swatches(theme: &Theme) -> Vec<(String, String)> {
    let colors = &theme.colors;
    [
        ("Background", colors.background),
        ("Text", colors.text),
        ("Secondary text", colors.text_secondary),
        ("Accent", colors.accent),
        ("Selection", colors.selection),
        ("Border", colors.border),
        ("Danger", colors.danger),
    ]
    .into_iter()
    .map(|(name, color)| (name.to_owned(), theme::hex(color)))
    .chain([
        (
            "Corner radius".to_owned(),
            format!("{} px", theme.metrics.radius),
        ),
        (
            "Font size".to_owned(),
            format!("{} px", theme.metrics.font_size),
        ),
        (
            "Font".to_owned(),
            theme
                .metrics
                .font_family
                .clone()
                .unwrap_or_else(|| "system".to_owned()),
        ),
    ])
    .collect()
}

impl Provider for ThemesProvider {
    fn info(&self) -> CommandInfo {
        CommandInfo {
            id: COMMAND_ID.to_owned(),
            name: "Themes".to_owned(),
            description: "Switch between light, dark and custom themes".to_owned(),
            aliases: vec!["theme".to_owned()],
            argument_mode: ArgumentMode::Optional,
            icon: Some(Icon::Glyph("◐".to_owned())),
        }
    }

    fn query(&self, query: &str, cx: &QueryContext) {
        // Picks up edits to theme files while the list is open.
        self.state.apply();
        let filter = query.trim().to_lowercase();
        let mut items = Vec::new();
        if let Some(notice) = ThemeState::lock(&self.notice).take() {
            items.push(ListItem {
                id: "notice".to_owned(),
                title: notice,
                icon: Some(Icon::Glyph("✓".to_owned())),
                ..ListItem::default()
            });
        }
        let prefers_dark = self.state.prefers_dark.load(Ordering::Acquire);
        let system_theme = if prefers_dark {
            Theme::dark()
        } else {
            Theme::light()
        };
        items.push(self.item(
            "system",
            format!(
                "Follows GNOME Appearance; {} now",
                if prefers_dark { "Dark" } else { "Light" }
            ),
            Detail {
                body: "Switches with Settings → Appearance → Style.".to_owned(),
                metadata: swatches(&system_theme),
            },
            None,
        ));
        for entry in theme::available(&self.state.dir) {
            let (resolved, _) = theme::resolve(&entry.name, prefers_dark, &self.state.dir);
            let subtitle = if entry.custom {
                theme::custom_path(&self.state.dir, &entry.name)
                    .display()
                    .to_string()
            } else {
                "Built-in".to_owned()
            };
            let body = if entry.custom {
                format!(
                    "Custom theme based on {}. Edit the file and reopen Askoala to see changes.",
                    if resolved.dark { "Dark" } else { "Light" }
                )
            } else {
                "Built-in theme. “Create Custom Theme from This” writes an editable copy."
                    .to_owned()
            };
            items.push(self.item(
                &entry.name,
                subtitle,
                Detail {
                    body,
                    metadata: swatches(&resolved),
                },
                entry.error.as_deref(),
            ));
        }
        items.retain(|item| {
            filter.is_empty() || item.id == "notice" || item.title.to_lowercase().contains(&filter)
        });
        cx.send(
            Some(View::List(ListView {
                items,
                empty_text: None,
                show_detail: true,
            })),
            Status::Ready,
        );
    }

    /// The window stays open so the new theme shows right away.
    fn invoke(&self, item_id: &str, action_id: &str) -> ActionOutcome {
        let Some(name) = item_id.strip_prefix("theme:") else {
            return ActionOutcome::KeepOpen;
        };
        let result = match action_id {
            "apply" => self
                .state
                .select(name)
                .map(|()| format!("Using {}", title(name))),
            "customize" => {
                let base = if name == "light" {
                    Theme::light()
                } else {
                    Theme::dark()
                };
                self.state.create_custom(&base).map(|created| {
                    format!(
                        "Created {created} in {}; edit it, then choose it here",
                        self.state.dir.display()
                    )
                })
            }
            _ => return ActionOutcome::KeepOpen,
        };
        match result {
            Ok(message) => self.set_notice(message),
            Err(error) => self.set_notice(format!("Failed: {error}")),
        }
        ActionOutcome::Refresh
    }
}
