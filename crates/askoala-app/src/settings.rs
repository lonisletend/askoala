//! Built-in `settings` command: every setting in
//! `askoala_core::settings::SETTINGS` plus the global hotkey, edited with
//! forms and written back to `config.toml` (`docs/design.md` section 10.1).

use std::{
    path::PathBuf,
    sync::{Arc, Mutex},
};

use askoala_core::{
    AppConfig, AppPaths,
    provider::{ActionOutcome, ArgumentMode, CommandInfo, FormOutcome, Provider, QueryContext},
    settings::{self, Apply, Kind, SETTINGS, Section, Setting},
    view::{
        Action, Detail, FieldKind, FieldValue, Form, FormField, FormValues, Icon, ListItem,
        ListView, SelectOption, Status, View,
    },
};
use askoala_platform_linux::hotkey;
use tracing::info;

use crate::updater::{
    self, CURRENT_VERSION, CheckOutcome, InstallKind, REPO_RELEASES_URL, UpdateMonitor,
    UpdateStatus,
};

pub(crate) const COMMAND_ID: &str = "settings";
const HOTKEY_ID: &str = "hotkey";
const TRANSLATE_HOTKEY_ID: &str = "translate_hotkey";
const UPDATE_ID: &str = "about:update";
const RESTART_ID: &str = "restart";
const FORM_PREFIX: &str = "setting:";

type Notify = Arc<dyn Fn(SettingsEvent) + Send + Sync>;

/// What the daemon must do after a change.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum SettingsEvent {
    /// Reload `config.toml` and apply what can change live.
    ConfigChanged,
    Restart,
}

pub(crate) struct SettingsProvider {
    paths: AppPaths,
    /// Command a new global shortcut runs.
    toggle_command: String,
    /// Command the translate-selection global shortcut runs.
    translate_command: String,
    updater: Arc<UpdateMonitor>,
    notify: Notify,
    notice: Mutex<Option<String>>,
    /// Restart-only settings changed since the daemon started.
    pending_restart: Mutex<bool>,
}

impl SettingsProvider {
    pub(crate) fn new(paths: &AppPaths, updater: Arc<UpdateMonitor>, notify: Notify) -> Self {
        let executable = std::env::current_exe()
            .ok()
            .filter(|path| !path.as_os_str().is_empty())
            .unwrap_or_else(|| PathBuf::from("askoala"));
        Self {
            paths: paths.clone(),
            toggle_command: format!("{} --toggle", executable.display()),
            translate_command: format!(
                "{} --toggle --plugin ai.translate --selection",
                executable.display()
            ),
            updater,
            notify,
            notice: Mutex::default(),
            pending_restart: Mutex::new(false),
        }
    }

    fn config(&self) -> AppConfig {
        AppConfig::load_or_default(&self.paths).0
    }

    fn set_notice(&self, text: impl Into<String>) {
        if let Ok(mut notice) = self.notice.lock() {
            *notice = Some(text.into());
        }
    }

    fn write(&self, setting: &Setting, value: Option<&toml::Value>) -> Result<(), String> {
        AppConfig::set_value(&self.paths, setting.key, value).map_err(|error| error.to_string())?;
        info!(key = setting.key, "setting changed");
        if setting.apply == Apply::Restart
            && let Ok(mut pending) = self.pending_restart.lock()
        {
            *pending = true;
        }
        (self.notify)(SettingsEvent::ConfigChanged);
        Ok(())
    }

    fn form(setting: &Setting, value: Option<&toml::Value>) -> Form {
        let field = if let Kind::Choice(options) = setting.kind {
            FormField {
                id: "value".to_owned(),
                label: setting.title.to_owned(),
                kind: FieldKind::Select {
                    options: options
                        .iter()
                        .map(|(value, title)| SelectOption {
                            value: (*value).to_owned(),
                            title: (*title).to_owned(),
                        })
                        .collect(),
                    value: setting.edit_text(value),
                },
                required: false,
                info: None,
            }
        } else {
            let label = match setting.kind {
                Kind::Integer { unit, .. } => format!("{} ({unit})", setting.title),
                _ => setting.title.to_owned(),
            };
            FormField::text("value", label, setting.edit_text(value))
        }
        .info(setting.description);
        Form {
            id: format!("{FORM_PREFIX}{}", setting.key),
            title: setting.title.to_owned(),
            description: (setting.apply == Apply::Restart)
                .then(|| "Takes effect after Askoala restarts.".to_owned()),
            fields: vec![field],
            submit_title: "Save".to_owned(),
            destructive: false,
            ..Form::default()
        }
    }

    fn confirm_form(setting: &Setting, warning: &str) -> Form {
        Form {
            id: format!("{FORM_PREFIX}{}", setting.key),
            title: format!("Turn on “{}”?", setting.title),
            description: Some(warning.to_owned()),
            fields: Vec::new(),
            submit_title: "Turn On".to_owned(),
            destructive: true,
            ..Form::default()
        }
    }

    fn item(setting: &Setting, config: &AppConfig, defaults: &AppConfig) -> ListItem {
        let value = config.value(setting.key);
        let default = defaults.value(setting.key);
        let changed = value != default;
        let shown = setting.display(value.as_ref());
        let mut actions = Vec::new();
        match setting.kind {
            Kind::Bool => {
                let on = matches!(value, Some(toml::Value::Boolean(true)));
                match (on, setting.confirm) {
                    (false, Some(warning)) => {
                        actions.push(Action::form(
                            "toggle",
                            "Turn On",
                            Self::confirm_form(setting, warning),
                        ));
                    }
                    _ => actions.push(Action::provider(
                        "toggle",
                        if on { "Turn Off" } else { "Turn On" },
                    )),
                }
            }
            Kind::Command(command) => actions.push(Action::open_command(command)),
            _ => actions.push(Action::form(
                "edit",
                "Change…",
                Self::form(setting, value.as_ref()),
            )),
        }
        if changed && !matches!(setting.kind, Kind::Command(_)) {
            actions.push(Action::provider("reset", "Reset to Default"));
        }
        let mut accessories = vec![shown.clone()];
        if changed {
            accessories.insert(0, "Modified".to_owned());
        }
        ListItem {
            id: format!("{FORM_PREFIX}{}", setting.key),
            title: setting.title.to_owned(),
            subtitle: Some(setting.section.title().to_owned()),
            icon: Some(Icon::Glyph(section_glyph(setting.section).to_owned())),
            accessories,
            detail: Some(Detail {
                image: None,
                body: setting.description.to_owned(),
                metadata: vec![
                    ("Value".to_owned(), shown),
                    ("Default".to_owned(), setting.display(default.as_ref())),
                    ("Key".to_owned(), setting.key.to_owned()),
                    (
                        "Applies".to_owned(),
                        match setting.apply {
                            Apply::Live => "immediately".to_owned(),
                            Apply::Restart => "after restart".to_owned(),
                        },
                    ),
                ],
            }),
            actions,
        }
    }

    fn hotkey_item(&self) -> ListItem {
        let current = hotkey::current();
        let (shown, body) = match &current {
            Ok(Some(shortcut)) if !shortcut.binding.is_empty() => (
                hotkey::display(&shortcut.binding),
                format!(
                    "GNOME custom shortcut “{}” runs “{}”.",
                    shortcut.name,
                    shortcut.command.trim()
                ),
            ),
            Ok(_) => (
                "Not set".to_owned(),
                "No GNOME shortcut opens Askoala yet.".to_owned(),
            ),
            Err(error) => (
                "Unavailable".to_owned(),
                format!("Cannot read GNOME shortcuts: {error}"),
            ),
        };
        let binding = current
            .ok()
            .flatten()
            .map(|shortcut| hotkey::display(&shortcut.binding))
            .unwrap_or_default();
        let form = Form {
            id: format!("{FORM_PREFIX}{HOTKEY_ID}"),
            title: "Open Askoala Shortcut".to_owned(),
            description: Some(
                "Saved as a GNOME custom shortcut. Shortcuts GNOME or another custom shortcut \
                 already uses are refused; leave it empty to remove it."
                    .to_owned(),
            ),
            fields: vec![
                FormField::text("value", "Shortcut", binding)
                    .placeholder("Alt+Space")
                    .info("Modifiers Ctrl, Alt, Shift, Super, then a key, e.g. Super+Space."),
            ],
            submit_title: "Save".to_owned(),
            destructive: false,
            ..Form::default()
        };
        ListItem {
            id: format!("{FORM_PREFIX}{HOTKEY_ID}"),
            title: "Open Askoala Shortcut".to_owned(),
            subtitle: Some(Section::General.title().to_owned()),
            icon: Some(Icon::Glyph(section_glyph(Section::General).to_owned())),
            accessories: vec![shown.clone()],
            detail: Some(Detail {
                image: None,
                body,
                metadata: vec![
                    ("Value".to_owned(), shown),
                    (
                        "Stored in".to_owned(),
                        "GNOME Settings → Keyboard".to_owned(),
                    ),
                ],
            }),
            actions: vec![
                Action::form("edit", "Change…", form),
                Action::copy(self.toggle_command.clone()),
            ],
        }
    }

    fn translate_hotkey_item(&self) -> ListItem {
        let current = hotkey::current_translate();
        let (shown, body) = match &current {
            Ok(Some(shortcut)) if !shortcut.binding.is_empty() => (
                hotkey::display(&shortcut.binding),
                format!(
                    "GNOME custom shortcut “{}” runs “{}”. Reads highlighted text (or the \
                     clipboard when nothing is selected) and opens AI Translate immediately.",
                    shortcut.name,
                    shortcut.command.trim()
                ),
            ),
            Ok(_) => (
                "Not set".to_owned(),
                "No shortcut is set for translating selected text yet. Reads the active \
                 selection, falling back to the clipboard."
                    .to_owned(),
            ),
            Err(error) => (
                "Unavailable".to_owned(),
                format!("Cannot read GNOME shortcuts: {error}"),
            ),
        };
        let binding = current
            .ok()
            .flatten()
            .map(|shortcut| hotkey::display(&shortcut.binding))
            .unwrap_or_default();
        let form = Form {
            id: format!("{FORM_PREFIX}{TRANSLATE_HOTKEY_ID}"),
            title: "Translate Selection Shortcut".to_owned(),
            description: Some(
                "Saved as a GNOME custom shortcut. Translates highlighted text (falling back to \
                 the clipboard). Leave empty to remove it."
                    .to_owned(),
            ),
            fields: vec![
                FormField::text("value", "Shortcut", binding)
                    .placeholder("Ctrl+Alt+T")
                    .info("Modifiers Ctrl, Alt, Shift, Super, then a key, e.g. Alt+T."),
            ],
            submit_title: "Save".to_owned(),
            destructive: false,
            ..Form::default()
        };
        ListItem {
            id: format!("{FORM_PREFIX}{TRANSLATE_HOTKEY_ID}"),
            title: "Translate Selection Shortcut".to_owned(),
            subtitle: Some(Section::General.title().to_owned()),
            icon: Some(Icon::Glyph(section_glyph(Section::General).to_owned())),
            accessories: vec![shown.clone()],
            detail: Some(Detail {
                image: None,
                body,
                metadata: vec![
                    ("Value".to_owned(), shown),
                    (
                        "Stored in".to_owned(),
                        "GNOME Settings → Keyboard".to_owned(),
                    ),
                ],
            }),
            actions: vec![
                Action::form("edit", "Change…", form),
                Action::copy(self.translate_command.clone()),
            ],
        }
    }

    fn update_item(&self) -> ListItem {
        let install_kind = updater::detect_install_kind();
        let install_label = match install_kind {
            InstallKind::UserLocal => "User install (~/.local/bin)",
            InstallKind::SystemPackage => "System package (RPM / dnf)",
        };
        let status = self.updater.status();
        let (subtitle, accessory, body, mut actions) = match status {
            UpdateStatus::Available { release, .. } => {
                let mut actions = Vec::new();
                if install_kind == InstallKind::UserLocal
                    && release.tarball_url.is_some()
                    && release.checksums_url.is_some()
                {
                    actions.push(Action::provider(
                        "install-update",
                        format!("Install Update {}", release.tag),
                    ));
                }
                actions.push(Action::provider("open-releases", "Open Release Page"));
                actions.push(Action::provider("check-updates", "Check Now"));
                let notes = if release.notes.is_empty() {
                    format!("Version {} is available on GitHub Releases.", release.tag)
                } else {
                    release.notes
                };
                (
                    format!(
                        "New version {} available (current v{CURRENT_VERSION})",
                        release.tag
                    ),
                    format!("{} available", release.tag),
                    notes,
                    actions,
                )
            }
            UpdateStatus::UpToDate { .. } => (
                format!("Up to date (v{CURRENT_VERSION})"),
                "Up to date".to_owned(),
                "You are running the latest published release of Askoala.".to_owned(),
                vec![
                    Action::provider("check-updates", "Check Now"),
                    Action::provider("open-releases", "Open Releases Page"),
                ],
            ),
            UpdateStatus::NoReleases { .. } => (
                format!("No published releases yet (v{CURRENT_VERSION})"),
                format!("v{CURRENT_VERSION}"),
                "No official GitHub Releases have been published yet.".to_owned(),
                vec![
                    Action::provider("check-updates", "Check Now"),
                    Action::provider("open-releases", "Open Releases Page"),
                ],
            ),
            UpdateStatus::Failed { message } => (
                "Last update check failed".to_owned(),
                "Check failed".to_owned(),
                format!("Could not reach GitHub Releases:\n\n{message}"),
                vec![
                    Action::provider("check-updates", "Retry Check"),
                    Action::provider("open-releases", "Open Releases Page"),
                ],
            ),
            UpdateStatus::Idle => (
                format!("Current version v{CURRENT_VERSION}"),
                format!("v{CURRENT_VERSION}"),
                "Check GitHub Releases for a newer version of Askoala.".to_owned(),
                vec![
                    Action::provider("check-updates", "Check Now"),
                    Action::provider("open-releases", "Open Releases Page"),
                ],
            ),
        };
        actions.push(Action::copy("askoala update"));
        ListItem {
            id: UPDATE_ID.to_owned(),
            title: "Check for Updates".to_owned(),
            subtitle: Some(subtitle),
            icon: Some(Icon::Glyph("↑".to_owned())),
            accessories: vec![accessory],
            detail: Some(Detail {
                image: None,
                body,
                metadata: vec![
                    ("Installed".to_owned(), format!("v{CURRENT_VERSION}")),
                    ("Install Type".to_owned(), install_label.to_owned()),
                    ("CLI".to_owned(), "askoala update".to_owned()),
                ],
            }),
            actions,
        }
    }

    fn about_items(&self) -> Vec<ListItem> {
        let config_path = self.paths.config_file();
        let mut items = vec![
            self.update_item(),
            ListItem {
                id: "about:config".to_owned(),
                title: "Configuration File".to_owned(),
                subtitle: Some(config_path.display().to_string()),
                icon: Some(Icon::Glyph("ⓘ".to_owned())),
                accessories: vec![format!("Askoala {CURRENT_VERSION}")],
                detail: Some(Detail {
                    image: None,
                    body:
                        "Every setting here is stored in this file. Edits by hand apply the next \
                           time Askoala opens."
                            .to_owned(),
                    metadata: vec![
                        ("Version".to_owned(), CURRENT_VERSION.to_owned()),
                        (
                            "Diagnostics".to_owned(),
                            "askoala doctor --export report.md".to_owned(),
                        ),
                    ],
                }),
                actions: vec![
                    Action::provider("open-config", "Edit config.toml"),
                    Action::copy(config_path.display().to_string()),
                ],
            },
        ];
        let pending = self.pending_restart.lock().is_ok_and(|pending| *pending);
        items.push(ListItem {
            id: RESTART_ID.to_owned(),
            title: "Restart Askoala".to_owned(),
            subtitle: Some(if pending {
                "Applies the changes marked “after restart”".to_owned()
            } else {
                "Reloads plugins and settings".to_owned()
            }),
            icon: Some(Icon::Glyph("↻".to_owned())),
            accessories: pending.then(|| "Needed".to_owned()).into_iter().collect(),
            actions: vec![Action::provider("restart", "Restart Askoala")],
            ..ListItem::default()
        });
        items
    }
}

fn section_glyph(section: Section) -> &'static str {
    match section {
        Section::General => "⚙",
        Section::Appearance => "◐",
        Section::Clipboard => "⧉",
        Section::Plugins => "◇",
    }
}

impl Provider for SettingsProvider {
    fn info(&self) -> CommandInfo {
        CommandInfo {
            id: COMMAND_ID.to_owned(),
            name: "Askoala Settings".to_owned(),
            description: "Preferences for the launcher, appearance and clipboard".to_owned(),
            aliases: vec!["prefs".to_owned()],
            argument_mode: ArgumentMode::Optional,
            icon: Some(Icon::Glyph("⚙".to_owned())),
        }
    }

    fn query(&self, query: &str, cx: &QueryContext) {
        let config = self.config();
        let defaults = AppConfig::default();
        let filter = query.trim().to_lowercase();
        let mut items: Vec<ListItem> = self
            .notice
            .lock()
            .ok()
            .and_then(|mut notice| notice.take())
            .map(|notice| ListItem {
                id: "notice".to_owned(),
                title: notice,
                icon: Some(Icon::Glyph("✓".to_owned())),
                ..ListItem::default()
            })
            .into_iter()
            .collect();
        let mut rows = vec![self.hotkey_item(), self.translate_hotkey_item()];
        rows.extend(
            SETTINGS
                .iter()
                .map(|setting| Self::item(setting, &config, &defaults)),
        );
        rows.extend(self.about_items());
        items.extend(rows.into_iter().filter(|item| {
            filter.is_empty()
                || item.title.to_lowercase().contains(&filter)
                || item
                    .subtitle
                    .as_deref()
                    .is_some_and(|subtitle| subtitle.to_lowercase().contains(&filter))
        }));
        cx.send(
            Some(View::List(ListView {
                items,
                empty_text: Some(format!("No setting matches “{}”", query.trim())),
                show_detail: true,
            })),
            Status::Ready,
        );
    }

    fn invoke(&self, item_id: &str, action_id: &str) -> ActionOutcome {
        match action_id {
            "restart" => {
                (self.notify)(SettingsEvent::Restart);
                return ActionOutcome::CloseWindow;
            }
            "open-config" => {
                let uri = format!("file://{}", self.paths.config_file().display());
                return match askoala_launch::launcher::open_uri(&uri) {
                    Ok(()) => ActionOutcome::CloseWindow,
                    Err(error) => {
                        self.set_notice(format!("Cannot open the file: {error}"));
                        ActionOutcome::Refresh
                    }
                };
            }
            "check-updates" => {
                match self.updater.check_now() {
                    Ok(CheckOutcome::Available(release)) => {
                        self.set_notice(format!(
                            "Update available: {} (current v{CURRENT_VERSION})",
                            release.tag
                        ));
                    }
                    Ok(CheckOutcome::UpToDate) => {
                        self.set_notice(format!("Askoala v{CURRENT_VERSION} is up to date"));
                    }
                    Ok(CheckOutcome::NoReleases) => {
                        self.set_notice("No published GitHub Releases yet");
                    }
                    Err(error) => {
                        self.set_notice(format!("Update check failed: {error}"));
                    }
                }
                return ActionOutcome::Refresh;
            }
            "install-update" => {
                let Some(release) = self.updater.available() else {
                    self.set_notice("No update is currently available");
                    return ActionOutcome::Refresh;
                };
                return match updater::install_release(&release, false) {
                    Ok(_) => {
                        (self.notify)(SettingsEvent::Restart);
                        ActionOutcome::CloseWindow
                    }
                    Err(error) => {
                        self.set_notice(format!("Update failed: {error}"));
                        ActionOutcome::Refresh
                    }
                };
            }
            "open-releases" => {
                let url = self
                    .updater
                    .available()
                    .map_or_else(|| REPO_RELEASES_URL.to_owned(), |release| release.html_url);
                return match askoala_launch::launcher::open_uri(&url) {
                    Ok(()) => ActionOutcome::CloseWindow,
                    Err(error) => {
                        self.set_notice(format!("Cannot open browser: {error}"));
                        ActionOutcome::Refresh
                    }
                };
            }
            _ => {}
        }
        let Some(setting) = item_id.strip_prefix(FORM_PREFIX).and_then(settings::find) else {
            return ActionOutcome::KeepOpen;
        };
        let result = match action_id {
            "toggle" => {
                let on = matches!(
                    self.config().value(setting.key),
                    Some(toml::Value::Boolean(true))
                );
                self.write(setting, Some(&toml::Value::Boolean(!on)))
                    .map(|()| format!("{} is {}", setting.title, if on { "off" } else { "on" }))
            }
            "reset" => self
                .write(setting, None)
                .map(|()| format!("{} reset to default", setting.title)),
            _ => return ActionOutcome::KeepOpen,
        };
        self.set_notice(result.unwrap_or_else(|error| format!("Failed: {error}")));
        ActionOutcome::Refresh
    }

    fn submit(&self, form_id: &str, values: &FormValues) -> FormOutcome {
        let Some(key) = form_id.strip_prefix(FORM_PREFIX) else {
            return FormOutcome::error("", "Unknown form");
        };
        let input = values
            .get("value")
            .map(FieldValue::as_text)
            .unwrap_or_default();
        if key == HOTKEY_ID || key == TRANSLATE_HOTKEY_ID {
            let accelerator = if input.trim().is_empty() {
                String::new()
            } else {
                match hotkey::parse(input) {
                    Ok(accelerator) => accelerator,
                    Err(error) => return FormOutcome::error("value", error),
                }
            };
            let result = if key == HOTKEY_ID {
                hotkey::set(&accelerator, &self.toggle_command)
            } else {
                hotkey::set_translate(&accelerator, &self.translate_command)
            };
            return match result {
                Ok(()) => {
                    self.set_notice(if accelerator.is_empty() {
                        "Removed the shortcut".to_owned()
                    } else if key == HOTKEY_ID {
                        format!("Askoala opens with {}", hotkey::display(&accelerator))
                    } else {
                        format!(
                            "Translate Selection runs with {}",
                            hotkey::display(&accelerator)
                        )
                    });
                    FormOutcome::done(ActionOutcome::Refresh)
                }
                Err(error) => FormOutcome::error("value", error),
            };
        }
        let Some(setting) = settings::find(key) else {
            return FormOutcome::error("", "Unknown setting");
        };
        // A confirmation form has no fields: it turns the setting on.
        let value = if values.is_empty() && setting.kind == Kind::Bool {
            Ok(toml::Value::Boolean(true))
        } else {
            setting.parse(input)
        };
        match value.map(|value| self.write(setting, Some(&value))) {
            Ok(Ok(())) => {
                self.set_notice(match setting.apply {
                    Apply::Live => format!("Saved {}", setting.title),
                    Apply::Restart => {
                        format!("Saved {}; restart Askoala to apply it", setting.title)
                    }
                });
                FormOutcome::done(ActionOutcome::Refresh)
            }
            Ok(Err(error)) => FormOutcome::error("", error),
            Err(error) => FormOutcome::error("value", error),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex, atomic::AtomicU64};

    use askoala_core::{
        AppConfig, AppPaths,
        provider::{ActionOutcome, Provider, QueryContext},
        view::{ActionKind, FieldValue, FormValues, ListItem, View},
    };

    use super::{SettingsEvent, SettingsProvider};

    fn items(provider: &SettingsProvider, text: &str) -> Vec<ListItem> {
        let updates = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::clone(&updates);
        let cx = QueryContext::new(
            1,
            Arc::new(AtomicU64::new(1)),
            Arc::new(move |update| sink.lock().unwrap().push(update)),
        );
        provider.query(text, &cx);
        let updates = updates.lock().unwrap();
        match &updates.last().unwrap().view {
            Some(View::List(list)) => list.items.clone(),
            other => panic!("{other:?}"),
        }
    }

    fn value(text: &str) -> FormValues {
        [("value".to_owned(), FieldValue::Text(text.to_owned()))].into()
    }

    #[test]
    #[allow(clippy::too_many_lines, reason = "one scenario end to end")]
    fn toggles_edits_validates_and_resets() {
        let root = tempfile::tempdir().unwrap();
        let dir = |name: &str| root.path().join(name);
        let paths = AppPaths::from_roots(
            &dir("config"),
            &dir("state"),
            &dir("cache"),
            &dir("data"),
            &dir("run"),
        )
        .unwrap();
        let events = Arc::new(Mutex::new(Vec::new()));
        let seen = Arc::clone(&events);
        let updater = Arc::new(crate::updater::UpdateMonitor::new(paths.clone()));
        let provider = SettingsProvider::new(
            &paths,
            updater,
            Arc::new(move |event| seen.lock().unwrap().push(event)),
        );

        let hide = &items(&provider, "hide when")[0];
        assert_eq!(hide.accessories, ["On"]);
        assert_eq!(provider.invoke(&hide.id, "toggle"), ActionOutcome::Refresh);
        assert!(
            !AppConfig::load_or_default(&paths)
                .0
                .window
                .hide_on_focus_loss
        );
        let listed = items(&provider, "hide when");
        assert_eq!(listed[0].title, "Hide When Focus Is Lost is off");
        let hide = &listed[1];
        assert_eq!(hide.accessories, ["Modified", "Off"]);

        let largest = items(&provider, "largest entry")
            .into_iter()
            .find(|item| item.title == "Largest Entry")
            .unwrap();
        let form = match &largest.actions[0].kind {
            ActionKind::Form { form } => form.clone(),
            other => panic!("{other:?}"),
        };
        assert!(
            provider
                .submit(&form.id, &value("0"))
                .errors
                .contains_key("value")
        );
        assert!(provider.submit(&form.id, &value("64")).errors.is_empty());
        assert_eq!(
            AppConfig::load_or_default(&paths)
                .0
                .clipboard
                .max_item_bytes,
            64 * 1024
        );

        let memory = items(&provider, "memory limit")
            .into_iter()
            .find(|item| item.title == "Plugin Memory Limit")
            .unwrap();
        assert!(
            provider
                .submit(&memory.id, &value("lots"))
                .errors
                .contains_key("value")
        );
        provider.submit(&memory.id, &value("1g"));
        assert_eq!(
            AppConfig::load_or_default(&paths).0.plugins.memory_max,
            "1G"
        );
        let restart = items(&provider, "restart askoala");
        assert_eq!(
            restart.last().unwrap().accessories,
            ["Needed"],
            "restart-only setting changed"
        );

        provider.invoke(&hide.id, "reset");
        assert!(
            AppConfig::load_or_default(&paths)
                .0
                .window
                .hide_on_focus_loss
        );

        // Turning off the sandbox requires the confirmation form.
        let unsandboxed = items(&provider, "without sandbox")
            .into_iter()
            .find(|item| item.title == "Allow Plugins Without Sandbox")
            .unwrap();
        assert!(matches!(
            unsandboxed.actions[0].kind,
            ActionKind::Form { .. }
        ));
        provider.submit(&unsandboxed.id, &FormValues::new());
        assert!(
            AppConfig::load_or_default(&paths)
                .0
                .plugins
                .allow_unsandboxed
        );

        let events = events.lock().unwrap();
        assert!(
            events
                .iter()
                .all(|event| *event == SettingsEvent::ConfigChanged)
        );
        assert_eq!(events.len(), 5);
    }
}
