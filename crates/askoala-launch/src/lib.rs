//! Built-in `launch` command: the root search over applications and
//! commands (`docs/design.md` section 8.1).

pub mod desktop;
pub mod icons;
pub mod index;
pub mod launcher;
pub mod scan;
pub mod source;
pub mod usage;

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{
        Arc, Condvar, Mutex, RwLock,
        mpsc::{self, Receiver, RecvTimeoutError, Sender},
    },
    thread,
    time::{Duration, Instant},
};

use askoala_core::{
    provider::{ActionOutcome, ArgumentMode, CommandInfo, FormOutcome, Provider, QueryContext},
    view::{Action, FormValues, Icon, ListItem, ListView, Status, View},
};
use notify::{RecursiveMode, Watcher};
use tracing::{info, warn};

use crate::{
    icons::IconResolver,
    index::{Entry, Index, Target},
    scan::ScanContext,
    usage::Usage,
};
pub use crate::{
    launcher::AppActivator,
    source::{RootEntry, RootSource},
};

pub const COMMAND_ID: &str = "launch";
const RESCAN_INTERVAL: Duration = Duration::from_secs(5 * 60);
const WATCH_DEBOUNCE: Duration = Duration::from_millis(500);
/// How long a query waits for the first index build before reporting loading.
const FIRST_BUILD_WAIT: Duration = Duration::from_secs(2);

/// Where applications and history come from; tests point this at fixtures.
#[derive(Clone, Debug)]
pub struct LaunchConfig {
    /// `applications` directories, highest priority first.
    pub application_dirs: Vec<PathBuf>,
    /// Shared state database for usage history.
    pub database: PathBuf,
    /// Watch directories and rescan periodically.
    pub watch: bool,
}

impl LaunchConfig {
    #[must_use]
    pub fn from_env(database: PathBuf) -> Self {
        Self {
            application_dirs: scan::application_dirs(&scan::data_dirs()),
            database,
            watch: true,
        }
    }
}

pub struct LaunchProvider {
    shared: Arc<Shared>,
    activator: Option<Arc<dyn AppActivator>>,
    sources: Vec<Arc<dyn RootSource>>,
    /// Index of source entries, rebuilt when a source's version changes.
    snapshot: Mutex<Option<Arc<SourceSnapshot>>>,
}

struct SourceSnapshot {
    versions: Vec<u64>,
    index: Index,
    entries: HashMap<String, RootEntry>,
}

struct Shared {
    /// Commands offered next to applications (built-ins and plugins).
    commands: RwLock<Vec<CommandInfo>>,
    /// Wakes the index thread for a rebuild.
    rebuild: Mutex<Sender<()>>,
    config: LaunchConfig,
    icons: IconResolver,
    usage: Usage,
    index: RwLock<Option<Arc<Index>>>,
    /// Signals the first completed build to waiting queries.
    built: (Mutex<bool>, Condvar),
    /// Error from the last build, shown when the index is empty.
    error: Mutex<Option<String>>,
}

impl LaunchProvider {
    /// Starts building the index in the background and, if configured, a
    /// watcher that rebuilds it on change.
    #[must_use]
    pub fn new(config: LaunchConfig, commands: Vec<CommandInfo>) -> Self {
        let data_dirs: Vec<PathBuf> = config
            .application_dirs
            .iter()
            .filter_map(|dir| dir.parent().map(Path::to_owned))
            .collect();
        let (rebuild, requests) = mpsc::channel();
        let shared = Arc::new(Shared {
            icons: IconResolver::from_env(&data_dirs),
            usage: Usage::open(&config.database),
            commands: RwLock::new(commands),
            rebuild: Mutex::new(rebuild),
            config,
            index: RwLock::default(),
            built: (Mutex::new(false), Condvar::new()),
            error: Mutex::default(),
        });
        let worker = Arc::clone(&shared);
        let spawned = thread::Builder::new()
            .name("askoala-launch-index".to_owned())
            .spawn(move || worker.maintain(&requests));
        if let Err(error) = spawned {
            warn!(%error, "cannot start the launch index thread; building inline");
            shared.rebuild();
        }
        Self {
            shared,
            activator: None,
            sources: Vec::new(),
            snapshot: Mutex::default(),
        }
    }

    /// Adds items owned by another command to the root search.
    #[must_use]
    pub fn with_source(mut self, source: Arc<dyn RootSource>) -> Self {
        self.sources.push(source);
        self
    }

    fn snapshot(&self) -> Arc<SourceSnapshot> {
        let versions: Vec<u64> = self.sources.iter().map(|source| source.version()).collect();
        let mut current = self
            .snapshot
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(snapshot) = current
            .as_ref()
            .filter(|snapshot| snapshot.versions == versions)
        {
            return Arc::clone(snapshot);
        }
        let mut entries = HashMap::new();
        let mut indexed = Vec::new();
        for (position, source) in self.sources.iter().enumerate() {
            for entry in source.entries() {
                indexed.push(source_entry(&entry, position));
                entries.insert(entry.key.clone(), entry);
            }
        }
        let snapshot = Arc::new(SourceSnapshot {
            versions,
            index: Index::new(indexed),
            entries,
        });
        *current = Some(Arc::clone(&snapshot));
        snapshot
    }

    fn source_for(&self, key: &str) -> Option<&Arc<dyn RootSource>> {
        self.sources
            .iter()
            .find(|source| key.starts_with(source.prefix()))
    }

    /// Prefer the desktop shell for opening apps, so running ones get focus.
    #[must_use]
    pub fn with_activator(mut self, activator: Arc<dyn AppActivator>) -> Self {
        self.activator = Some(activator);
        self
    }

    /// Replaces the command entries, e.g. after plugins were installed or
    /// disabled. The index is rebuilt in the background.
    pub fn set_commands(&self, commands: Vec<CommandInfo>) {
        if let Ok(mut current) = self.shared.commands.write() {
            *current = commands;
        }
        let sent = self
            .shared
            .rebuild
            .lock()
            .is_ok_and(|sender| sender.send(()).is_ok());
        if !sent {
            self.shared.rebuild();
        }
    }

    /// Number of indexed entries, once built.
    #[must_use]
    pub fn indexed(&self) -> Option<usize> {
        self.shared.current().map(|index| index.len())
    }
}

impl Shared {
    fn current(&self) -> Option<Arc<Index>> {
        self.index.read().ok().and_then(|index| index.clone())
    }

    fn wait_for_first_build(&self) {
        let (lock, ready) = &self.built;
        let Ok(guard) = lock.lock() else { return };
        let _ = ready.wait_timeout_while(guard, FIRST_BUILD_WAIT, |built| !*built);
    }

    /// Builds the index, then keeps it current until the process exits:
    /// on requests from [`LaunchProvider::set_commands`] and, when watching,
    /// on file changes and periodically.
    fn maintain(&self, receiver: &Receiver<()>) {
        self.rebuild();
        if !self.config.watch {
            while receiver.recv().is_ok() {
                while receiver.recv_timeout(WATCH_DEBOUNCE).is_ok() {}
                self.rebuild();
            }
            return;
        }
        let sender = self
            .rebuild
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        let watcher = notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
            if event.is_ok_and(|event| !event.kind.is_access()) {
                let _ = sender.send(());
            }
        });
        let _watcher = match watcher {
            Ok(mut watcher) => {
                for dir in self
                    .config
                    .application_dirs
                    .iter()
                    .filter(|dir| dir.is_dir())
                {
                    if let Err(error) = watcher.watch(dir, RecursiveMode::Recursive) {
                        warn!(dir = %dir.display(), %error, "cannot watch application directory");
                    }
                }
                Some(watcher)
            }
            Err(error) => {
                warn!(%error, "file watching unavailable; relying on periodic rescans");
                None
            }
        };
        let mut next_rescan = Instant::now() + RESCAN_INTERVAL;
        loop {
            let timeout = next_rescan.saturating_duration_since(Instant::now());
            match receiver.recv_timeout(timeout) {
                Ok(()) => {
                    // Debounce bursts such as package installs.
                    while receiver.recv_timeout(WATCH_DEBOUNCE).is_ok() {}
                    info!("applications or commands changed; rebuilding index");
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => thread::sleep(timeout),
            }
            self.rebuild();
            next_rescan = Instant::now() + RESCAN_INTERVAL;
        }
    }

    fn rebuild(&self) {
        let started = Instant::now();
        let apps = scan::scan(&self.config.application_dirs, &ScanContext::from_env());
        let commands = self
            .commands
            .read()
            .map(|commands| commands.clone())
            .unwrap_or_default();
        let error = (apps.is_empty() && commands.is_empty())
            .then(|| "No applications found in the XDG data directories".to_owned());
        let mut entries: Vec<Entry> = apps
            .into_iter()
            .map(|app| {
                let mut terms: Vec<String> = app.generic_name.iter().cloned().collect();
                terms.extend(app.keywords);
                terms.extend(app.executable);
                Entry {
                    key: format!("app:{}", app.id),
                    icon: app
                        .icon
                        .as_deref()
                        .and_then(|icon| self.icons.resolve(icon)),
                    glyph: app.name.chars().next().map(String::from),
                    subtitle: app.comment.or(app.generic_name),
                    name: app.name,
                    terms,
                    target: Target::App(app.path),
                }
            })
            .collect();
        entries.extend(commands.iter().map(|command| {
            let mut terms = command.aliases.clone();
            terms.push(command.id.clone());
            Entry {
                key: format!("command:{}", command.id),
                name: command.name.clone(),
                subtitle: Some(command.description.clone()).filter(|text| !text.is_empty()),
                icon: match &command.icon {
                    Some(Icon::File(path)) => Some(path.clone()),
                    _ => None,
                },
                glyph: match &command.icon {
                    Some(Icon::Glyph(glyph)) => Some(glyph.clone()),
                    _ => None,
                },
                terms,
                target: Target::Command(command.id.clone()),
            }
        }));
        let index = Index::new(entries);
        info!(
            entries = index.len(),
            elapsed_ms = started.elapsed().as_millis(),
            "launch index built"
        );
        if let Ok(mut current) = self.index.write() {
            *current = Some(Arc::new(index));
        }
        if let Ok(mut current) = self.error.lock() {
            *current = error;
        }
        let (lock, ready) = &self.built;
        if let Ok(mut built) = lock.lock() {
            *built = true;
            ready.notify_all();
        }
    }
}

/// The launch command's entry, also listed by the plugin manager.
#[must_use]
pub fn command_info() -> CommandInfo {
    CommandInfo {
        id: COMMAND_ID.to_owned(),
        name: "Search".to_owned(),
        description: "Applications and commands".to_owned(),
        aliases: Vec::new(),
        argument_mode: ArgumentMode::Optional,
        icon: Some(Icon::Glyph("⌕".to_owned())),
    }
}

fn source_entry(entry: &RootEntry, position: usize) -> Entry {
    Entry {
        key: entry.key.clone(),
        name: entry.name.clone(),
        subtitle: entry.subtitle.clone(),
        icon: entry.icon.clone(),
        glyph: entry.glyph.clone(),
        terms: entry.terms.clone(),
        target: Target::Source(position),
    }
}

fn root_item(entry: &RootEntry) -> ListItem {
    ListItem {
        id: entry.key.clone(),
        title: entry.name.clone(),
        subtitle: entry.subtitle.clone(),
        icon: entry
            .icon
            .clone()
            .map(Icon::File)
            .or_else(|| entry.glyph.clone().map(Icon::Glyph)),
        accessories: vec![entry.accessory.clone()],
        actions: entry.actions.clone(),
        ..ListItem::default()
    }
}

fn to_item(entry: &Entry) -> ListItem {
    let icon = entry
        .icon
        .clone()
        .map(Icon::File)
        .or_else(|| entry.glyph.clone().map(Icon::Glyph));
    match &entry.target {
        Target::App(_) => ListItem {
            id: entry.key.clone(),
            title: entry.name.clone(),
            subtitle: entry.subtitle.clone(),
            icon,
            accessories: vec!["Application".to_owned()],
            actions: vec![
                Action::provider("open", "Open Application"),
                Action::provider("new-window", "Open New Window"),
                Action::copy(&entry.name),
            ],
            ..ListItem::default()
        },
        Target::Command(command) => ListItem {
            id: entry.key.clone(),
            title: entry.name.clone(),
            subtitle: entry.subtitle.clone(),
            icon,
            accessories: vec!["Command".to_owned()],
            actions: vec![Action::open_command(command)],
            ..ListItem::default()
        },
        // Resolved through the source snapshot before rendering.
        Target::Source(_) => ListItem::default(),
    }
}

impl Provider for LaunchProvider {
    fn info(&self) -> CommandInfo {
        command_info()
    }

    /// Forms of source entries go back to their source.
    fn submit(&self, form_id: &str, values: &FormValues) -> FormOutcome {
        match self.source_for(form_id) {
            Some(source) => source.submit(form_id, values),
            None => FormOutcome::error("", "Unknown form"),
        }
    }

    fn query(&self, query: &str, cx: &QueryContext) {
        if self.shared.current().is_none() {
            cx.send(None, Status::Loading);
            self.shared.wait_for_first_build();
        }
        let Some(index) = self.shared.current() else {
            cx.send(
                None,
                Status::Error("The application index is not ready".to_owned()),
            );
            return;
        };
        let error = self
            .shared
            .error
            .lock()
            .ok()
            .and_then(|error| error.clone());
        let snapshot = self.snapshot();
        if let (true, Some(error)) = (index.is_empty() && snapshot.index.is_empty(), error) {
            cx.send(None, Status::Error(error));
            return;
        }
        let frecency = self.shared.usage.scores(usage::now());
        let mut ranked = index.search_scored(query, &frecency);
        ranked.extend(snapshot.index.search_scored(query, &frecency));
        // Stable: within equal scores, apps and commands stay first.
        ranked.sort_by(|a, b| b.0.total_cmp(&a.0));
        let mut items: Vec<ListItem> = self
            .sources
            .iter()
            .flat_map(|source| source.argument_entries(query))
            .map(|entry| root_item(&entry))
            .collect();
        items.extend(ranked.into_iter().map(|(_, entry)| {
            match entry.target {
                Target::Source(_) => snapshot
                    .entries
                    .get(&entry.key)
                    .map(root_item)
                    .unwrap_or_default(),
                _ => to_item(entry),
            }
        }));
        cx.send(
            Some(View::List(ListView {
                items,
                empty_text: Some(format!(
                    "No applications or commands match “{}”",
                    query.trim()
                )),
                show_detail: false,
            })),
            Status::Ready,
        );
    }

    /// `open` focuses a running app or launches it; `new-window` asks for
    /// another window. Without a shell activator both use `gio launch`, and
    /// the app itself decides (Chrome opens a window, single-instance GTK apps
    /// present the existing one).
    fn invoke(&self, item_id: &str, action_id: &str) -> ActionOutcome {
        if let Some(source) = self.source_for(item_id) {
            let outcome = source.invoke(item_id, action_id);
            if outcome == ActionOutcome::CloseWindow {
                self.shared
                    .usage
                    .record(&source.usage_key(item_id), usage::now());
            }
            return outcome;
        }
        let new_window = match action_id {
            "open" => false,
            "new-window" => true,
            _ => return ActionOutcome::KeepOpen,
        };
        let Some(path) = self
            .shared
            .current()
            .and_then(|index| index.app_path(item_id))
        else {
            warn!(item_id, "unknown application");
            return ActionOutcome::KeepOpen;
        };
        let desktop_id = item_id.strip_prefix("app:").unwrap_or(item_id);
        let activated = self.activator.as_ref().is_some_and(|activator| {
            activator
                .activate(desktop_id, new_window)
                .inspect_err(|error| warn!(%error, desktop_id, "shell activation failed"))
                .unwrap_or(false)
        });
        let result = if activated {
            Ok(())
        } else {
            launcher::launch(&path)
        };
        match result {
            Ok(()) => {
                self.shared.usage.record(item_id, usage::now());
                ActionOutcome::CloseWindow
            }
            Err(error) => {
                warn!(%error, "launch failed");
                ActionOutcome::KeepOpen
            }
        }
    }
}
