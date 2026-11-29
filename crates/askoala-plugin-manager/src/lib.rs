//! Built-in `plugin` command: lists plugins with their state, permissions and
//! health, and installs, enables, disables, restarts and removes them
//! (`docs/design.md` section 8.3).
//!
//! Typing a path (`/…`, `~/…`, `./…`) offers to install the package there.

use std::{
    env,
    fmt::Write as _,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::SystemTime,
};

use askoala_core::{
    provider::{ActionOutcome, ArgumentMode, CommandInfo, FormOutcome, Provider, QueryContext},
    view::{Action, Detail, Form, FormValues, Icon, ListItem, ListView, Status, View},
};
use askoala_plugin_runtime::{PluginHost, PluginStatus};
use tracing::warn;

pub const COMMAND_ID: &str = "plugin";
const INSTALL_PREFIX: &str = "install:";
const PLUGIN_PREFIX: &str = "plugin:";
const BUILTIN_PREFIX: &str = "builtin:";
/// Settings forms opened from the plugin list carry the plugin id.
const SETTINGS_PREFIX: &str = "plugin-settings:";

type OnChange = Arc<dyn Fn() + Send + Sync>;
/// Desktop integration rows (name, state), e.g. clipboard and blur.
type IntegrationStatus = Arc<dyn Fn() -> Vec<(String, String)> + Send + Sync>;

pub struct PluginManager {
    host: Arc<PluginHost>,
    /// In-process commands, shown read-only.
    builtins: Vec<CommandInfo>,
    /// Called after the plugin set changed so the host can rebuild routing.
    on_change: OnChange,
    /// Result of the last action, shown above the list until the next one.
    notice: Mutex<Option<Notice>>,
    integrations: Option<IntegrationStatus>,
}

#[derive(Clone)]
struct Notice {
    ok: bool,
    text: String,
}

impl PluginManager {
    #[must_use]
    pub fn new(host: Arc<PluginHost>, builtins: Vec<CommandInfo>, on_change: OnChange) -> Self {
        Self {
            host,
            builtins,
            on_change,
            notice: Mutex::default(),
            integrations: None,
        }
    }

    /// Adds a "Desktop Integration" entry listing what the platform offers.
    #[must_use]
    pub fn with_integrations(mut self, status: IntegrationStatus) -> Self {
        self.integrations = Some(status);
        self
    }

    fn integration_item(&self) -> Option<ListItem> {
        let rows = (self.integrations.as_ref()?)();
        let summary = rows
            .iter()
            .filter(|(name, _)| name != "Extension")
            .map(|(name, state)| format!("{name}: {state}"))
            .collect::<Vec<_>>()
            .join(" · ");
        Some(ListItem {
            id: "integration".to_owned(),
            title: "Desktop Integration".to_owned(),
            subtitle: Some(summary),
            icon: Some(Icon::Glyph("◎".to_owned())),
            accessories: vec!["GNOME".to_owned()],
            detail: Some(Detail {
                image: None,
                body: "What the Askoala GNOME Shell extension currently provides. \
                       `askoala doctor` prints the same with more detail."
                    .to_owned(),
                metadata: rows,
            }),
            actions: vec![Action::copy("askoala doctor")],
        })
    }

    fn set_notice(&self, ok: bool, text: String) {
        if !ok {
            warn!(%text, "plugin action failed");
        }
        if let Ok(mut notice) = self.notice.lock() {
            *notice = Some(Notice { ok, text });
        }
    }

    fn take_notice(&self) -> Option<Notice> {
        self.notice.lock().ok().and_then(|mut notice| notice.take())
    }

    fn list(&self, filter: &str) -> ListView {
        let filter = filter.to_lowercase();
        let matches = |id: &str, name: &str| {
            filter.is_empty() || id.contains(&filter) || name.to_lowercase().contains(&filter)
        };
        let mut items: Vec<ListItem> = self.take_notice().map(notice_item).into_iter().collect();
        if matches(
            "integration",
            "desktop integration gnome clipboard paste blur",
        ) {
            items.extend(self.integration_item());
        }
        items.extend(
            self.host
                .statuses()
                .iter()
                .filter(|status| matches(&status.manifest.id, &status.manifest.name))
                .map(|status| {
                    let settings = self
                        .host
                        .settings_form(&status.manifest.id)
                        .map(|mut form| {
                            form.id = format!("{SETTINGS_PREFIX}{}", status.manifest.id);
                            form
                        });
                    plugin_item(status, settings)
                }),
        );
        items.extend(
            self.builtins
                .iter()
                .filter(|info| matches(&info.id, &info.name))
                .map(builtin_item),
        );
        if filter.is_empty() {
            items.extend(self.host.problems().iter().map(|(dir, problem)| ListItem {
                id: format!("problem:{}", dir.display()),
                title: format!("Skipped {}", dir.display()),
                subtitle: Some(problem.clone()),
                icon: Some(Icon::Glyph("!".to_owned())),
                accessories: vec!["Problem".to_owned()],
                detail: Some(Detail {
                    image: None,
                    body: problem.clone(),
                    metadata: vec![("Directory".to_owned(), dir.display().to_string())],
                }),
                actions: vec![Action::copy(dir.display().to_string())],
            }));
        }
        ListView {
            items,
            empty_text: Some(format!("No plugins match “{filter}”")),
            show_detail: true,
        }
    }

    fn install_preview(&self, path: &Path) -> ListView {
        let notice = self.take_notice();
        let mut items: Vec<ListItem> = notice.clone().map(notice_item).into_iter().collect();
        let display = path.display().to_string();
        if !path.exists() {
            return ListView {
                items,
                empty_text: Some(format!("Nothing at {display}")),
                show_detail: true,
            };
        }
        items.push(match self.host.prepare(path) {
            Ok(prepared) => {
                let manifest = prepared.manifest();
                let installed = self
                    .host
                    .statuses()
                    .into_iter()
                    .find(|status| status.manifest.id == manifest.id);
                let verb = match &installed {
                    Some(status) if status.manifest.version == manifest.version => "Reinstall",
                    Some(_) => "Upgrade",
                    None => "Install",
                };
                let mut metadata = vec![
                    ("ID".to_owned(), manifest.id.clone()),
                    ("Version".to_owned(), manifest.version.clone()),
                    ("Package".to_owned(), display.clone()),
                    ("Grants".to_owned(), capability_list(&manifest.capabilities)),
                ];
                if let Some(status) = &installed {
                    metadata.push((
                        "Installed".to_owned(),
                        format!("{} ({})", status.manifest.version, status.source.label()),
                    ));
                }
                ListItem {
                    id: format!("{INSTALL_PREFIX}{display}"),
                    title: format!("{verb} {} {}", manifest.name, manifest.version),
                    subtitle: Some(if manifest.capabilities.is_empty() {
                        "Requests no capabilities".to_owned()
                    } else {
                        format!("Grants {}", manifest.capabilities.join(", "))
                    }),
                    icon: Some(glyph(manifest.icon.as_deref(), &manifest.name)),
                    accessories: vec!["Package".to_owned()],
                    detail: Some(Detail {
                        image: None,
                        body: format!(
                            "{}\n\nInstalling grants every capability listed here. \
                             You can revoke them later from this command.",
                            manifest.description
                        ),
                        metadata,
                    }),
                    actions: vec![Action::provider("install", verb)],
                }
            }
            Err(error) => ListItem {
                id: format!("invalid:{display}"),
                title: format!("Cannot install {display}"),
                subtitle: Some(error.to_string()),
                icon: Some(Icon::Glyph("!".to_owned())),
                accessories: vec!["Package".to_owned()],
                detail: Some(Detail {
                    image: None,
                    body: error.to_string(),
                    metadata: vec![("Package".to_owned(), display.clone())],
                }),
                actions: Vec::new(),
            },
        });
        ListView {
            items,
            empty_text: None,
            show_detail: true,
        }
    }

    fn install(&self, path: &Path) -> Result<String, String> {
        let prepared = self.host.prepare(path).map_err(|error| error.to_string())?;
        let granted = prepared.manifest().capabilities.clone();
        let installed = self.host.install(prepared, granted)?;
        Ok(match installed.previous {
            Some(previous) => format!(
                "Upgraded {} from {previous} to {}",
                installed.manifest.name, installed.manifest.version
            ),
            None => format!(
                "Installed {} {}",
                installed.manifest.name, installed.manifest.version
            ),
        })
    }

    fn manage(&self, id: &str, action: &str) -> Result<String, String> {
        let name = self
            .host
            .statuses()
            .into_iter()
            .find(|status| status.manifest.id == id)
            .map_or_else(|| id.to_owned(), |status| status.manifest.name);
        if let Some(capability) = action.strip_prefix("grant:") {
            self.host.set_granted(id, capability, true)?;
            return Ok(format!("Granted {capability} to {name}"));
        }
        if let Some(capability) = action.strip_prefix("revoke:") {
            self.host.set_granted(id, capability, false)?;
            return Ok(format!(
                "Revoked {capability} from {name}; it restarts on next use"
            ));
        }
        match action {
            "enable" => self
                .host
                .set_enabled(id, true)
                .map(|()| format!("Enabled {name}")),
            "disable" => self
                .host
                .set_enabled(id, false)
                .map(|()| format!("Disabled {name}")),
            "restart" => self
                .host
                .restart(id)
                .map(|()| format!("{name} restarts on next use")),
            "uninstall" => self
                .host
                .uninstall(id, false)
                .map(|()| format!("Uninstalled {name}; its data was kept")),
            "purge" => self
                .host
                .uninstall(id, true)
                .map(|()| format!("Uninstalled {name} and deleted its data")),
            other => Err(format!("unknown action {other}")),
        }
    }
}

impl PluginManager {
    fn submit_settings(&self, id: &str, values: &FormValues) -> FormOutcome {
        match self.host.save_settings(id, values) {
            Ok(()) => {
                self.set_notice(true, format!("Saved settings of {id}"));
                FormOutcome::done(ActionOutcome::Refresh)
            }
            Err(errors) => FormOutcome {
                outcome: ActionOutcome::KeepOpen,
                errors,
                notice: None,
            },
        }
    }
}

impl Provider for PluginManager {
    fn submit(&self, form_id: &str, values: &FormValues) -> FormOutcome {
        match form_id.strip_prefix(SETTINGS_PREFIX) {
            Some(id) => self.submit_settings(id, values),
            None => FormOutcome::error("", "Unknown form"),
        }
    }

    fn info(&self) -> CommandInfo {
        CommandInfo {
            id: COMMAND_ID.to_owned(),
            name: "Plugins".to_owned(),
            description: "Manage, install and remove plugins".to_owned(),
            aliases: vec!["plugins".to_owned()],
            argument_mode: ArgumentMode::Optional,
            icon: Some(Icon::Glyph("◇".to_owned())),
        }
    }

    fn query(&self, query: &str, cx: &QueryContext) {
        let query = query.trim();
        let view = match package_path(query) {
            Some(path) => {
                cx.send(None, Status::Loading);
                self.install_preview(&path)
            }
            None => self.list(query),
        };
        cx.send(Some(View::List(view)), Status::Ready);
    }

    fn invoke(&self, item_id: &str, action_id: &str) -> ActionOutcome {
        let installing = item_id.starts_with(INSTALL_PREFIX);
        let result = if let Some(path) = item_id.strip_prefix(INSTALL_PREFIX) {
            self.install(Path::new(path))
        } else if let Some(id) = item_id.strip_prefix(PLUGIN_PREFIX) {
            self.manage(id, action_id)
        } else {
            return ActionOutcome::KeepOpen;
        };
        let changed = result.is_ok();
        match result {
            Ok(message) => self.set_notice(true, message),
            Err(message) => self.set_notice(false, message),
        }
        if changed {
            (self.on_change)();
        }
        // After an install the typed path is done with; show the list. A
        // failed install keeps the path so it can be corrected.
        if installing && changed {
            ActionOutcome::ClearArguments
        } else {
            ActionOutcome::Refresh
        }
    }
}

/// Text that names a package: an absolute, home-relative or `./` path.
fn package_path(query: &str) -> Option<PathBuf> {
    if let Some(rest) = query.strip_prefix("~/") {
        return env::var_os("HOME").map(|home| PathBuf::from(home).join(rest));
    }
    (query.starts_with('/') || query.starts_with("./") || query.starts_with("../"))
        .then(|| PathBuf::from(query))
}

fn glyph(icon: Option<&str>, name: &str) -> Icon {
    Icon::Glyph(icon.map_or_else(|| name.chars().take(1).collect(), str::to_owned))
}

fn capability_list(capabilities: &[String]) -> String {
    if capabilities.is_empty() {
        "none".to_owned()
    } else {
        capabilities.join(", ")
    }
}

fn commands_label(count: usize) -> String {
    if count == 1 {
        "1 command".to_owned()
    } else {
        format!("{count} commands")
    }
}

fn shortcut_command(id: &str) -> String {
    format!("askoala --toggle --plugin {id}")
}

/// Plugin output goes to the daemon's journal, tagged with the plugin id.
fn log_command(id: &str) -> String {
    format!("journalctl --user -t askoala --since today --grep 'plugin.*{id}'")
}

fn notice_item(notice: Notice) -> ListItem {
    ListItem {
        id: "notice".to_owned(),
        title: notice.text.clone(),
        icon: Some(Icon::Glyph(if notice.ok { "✓" } else { "!" }.to_owned())),
        accessories: vec![if notice.ok { "Done" } else { "Failed" }.to_owned()],
        detail: Some(Detail {
            image: None,
            body: notice.text.clone(),
            metadata: Vec::new(),
        }),
        actions: vec![Action::copy(notice.text)],
        ..ListItem::default()
    }
}

fn state_label(status: &PluginStatus) -> &'static str {
    match &status.health {
        None => "Disabled",
        Some(health) if health.breaker_open_for.is_some() => "Paused",
        Some(health) if health.pid.is_some() => "Running",
        Some(health) if health.recent_crashes > 0 => "Crashed",
        Some(_) => "Enabled",
    }
}

fn ago(at: SystemTime) -> String {
    let seconds = at.elapsed().map_or(0, |elapsed| elapsed.as_secs());
    match seconds {
        0..60 => format!("{seconds} s ago"),
        60..3600 => format!("{} min ago", seconds / 60),
        _ => format!("{} h ago", seconds / 3600),
    }
}

#[allow(clippy::too_many_lines, reason = "one detail pane, field by field")]
fn plugin_item(status: &PluginStatus, settings: Option<Form>) -> ListItem {
    let manifest = &status.manifest;
    let id = &manifest.id;
    let mut metadata = vec![
        ("ID".to_owned(), id.clone()),
        ("Version".to_owned(), manifest.version.clone()),
        ("Source".to_owned(), status.source.label().to_owned()),
        ("Directory".to_owned(), status.dir.display().to_string()),
        ("Status".to_owned(), state_label(status).to_owned()),
    ];
    let mut body = manifest.description.clone();
    if let Some(health) = &status.health {
        metadata.push((
            "Process".to_owned(),
            health
                .pid
                .map_or_else(|| "not running".to_owned(), |pid| format!("pid {pid}")),
        ));
        metadata.push((
            "Crashes (1 min)".to_owned(),
            health.recent_crashes.to_string(),
        ));
        if let Some(seconds) = health.breaker_open_for {
            metadata.push(("Paused for".to_owned(), format!("{seconds} s")));
        }
        if !health.errors.is_empty() {
            body.push_str("\n\nRecent errors:");
            for (at, error) in health.errors.iter().rev() {
                let _ = write!(body, "\n• {} — {error}", ago(*at));
            }
        }
    }
    metadata.push((
        "Requested".to_owned(),
        capability_list(&manifest.capabilities),
    ));
    metadata.push(("Granted".to_owned(), capability_list(&status.granted)));
    body.push_str("\n\nCommands:");
    for command in &manifest.commands {
        let aliases = if command.aliases.is_empty() {
            String::new()
        } else {
            format!(" (type {})", command.aliases.join(", "))
        };
        let _ = write!(
            body,
            "\n• {}{aliases} — {}",
            command.name,
            shortcut_command(&manifest.command_id(command))
        );
    }
    let _ = write!(body, "\n\nLogs: {}", log_command(id));
    metadata.push(("Commands".to_owned(), manifest.commands.len().to_string()));

    let mut actions = Vec::new();
    if status.enabled {
        // One entry per command; the action panel holds at most 16 actions.
        for command in manifest.commands.iter().take(6) {
            actions.push(Action {
                title: format!("Open {}", command.name),
                id: format!("open:{}", command.id),
                ..Action::open_command(manifest.command_id(command))
            });
        }
        actions.push(Action::provider("disable", "Disable Plugin"));
        actions.push(Action::provider("restart", "Restart Plugin"));
    } else {
        actions.push(Action::provider("enable", "Enable Plugin"));
    }
    if let Some(form) = settings {
        actions.push(Action::form("settings", "Plugin Settings…", form));
    }
    for capability in &manifest.capabilities {
        actions.push(if status.granted.contains(capability) {
            Action::provider(
                format!("revoke:{capability}"),
                format!("Revoke {capability}"),
            )
        } else {
            Action::provider(format!("grant:{capability}"), format!("Grant {capability}"))
        });
    }
    if let Some(command) = manifest.commands.first() {
        actions.push(Action {
            id: "copy-shortcut".to_owned(),
            title: format!("Copy Shortcut Command ({})", command.name),
            ..Action::copy(shortcut_command(&manifest.command_id(command)))
        });
    }
    actions.push(Action {
        id: "copy-logs".to_owned(),
        title: "Copy Log Command".to_owned(),
        ..Action::copy(log_command(id))
    });
    if status.removable() {
        actions.push(Action::provider("uninstall", "Uninstall (Keep Data)"));
        actions.push(Action::provider("purge", "Uninstall and Delete Data"));
    }

    ListItem {
        id: format!("{PLUGIN_PREFIX}{id}"),
        title: manifest.name.clone(),
        subtitle: Some(manifest.description.clone()).filter(|text| !text.is_empty()),
        icon: Some(glyph(manifest.icon.as_deref(), &manifest.name)),
        accessories: vec![
            commands_label(manifest.commands.len()),
            manifest.version.clone(),
            state_label(status).to_owned(),
        ],
        detail: Some(Detail {
            body,
            image: None,
            metadata,
        }),
        actions,
    }
}

fn builtin_item(info: &CommandInfo) -> ListItem {
    ListItem {
        id: format!("{BUILTIN_PREFIX}{}", info.id),
        title: info.name.clone(),
        subtitle: Some(info.description.clone()).filter(|text| !text.is_empty()),
        icon: info.icon.clone(),
        accessories: vec!["Built-in".to_owned()],
        detail: Some(Detail {
            image: None,
            body: format!(
                "{}\n\nBuilt-in commands are part of Askoala and cannot be disabled or \
                 uninstalled.",
                info.description
            ),
            metadata: vec![
                ("ID".to_owned(), info.id.clone()),
                ("Source".to_owned(), "built-in".to_owned()),
                ("Shortcut".to_owned(), shortcut_command(&info.id)),
            ],
        }),
        actions: vec![
            Action::open_command(&info.id),
            Action {
                id: "copy-shortcut".to_owned(),
                title: "Copy Shortcut Command".to_owned(),
                ..Action::copy(shortcut_command(&info.id))
            },
        ],
    }
}

#[cfg(test)]
mod tests {
    use super::package_path;

    #[test]
    fn only_path_like_text_is_a_package() {
        assert!(package_path("/tmp/x.tar.gz").is_some());
        assert!(package_path("./pkg").is_some());
        assert!(package_path("~/pkg").is_some());
        assert!(package_path("hello").is_none());
        assert!(package_path("").is_none());
    }
}
