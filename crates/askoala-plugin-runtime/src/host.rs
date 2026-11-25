//! The set of discovered plugins with their enabled flags and grants
//! (`docs/design.md` section 8.3). The daemon keeps one to serve queries;
//! the CLI makes a short-lived one to install and manage plugins.

use std::{
    collections::{BTreeMap, HashMap},
    fs,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, MutexGuard},
};

use askoala_core::{
    provider::Provider,
    view::{Form, FormValues},
};
use askoala_protocol::manifest::Manifest;
use tracing::{info, warn};

use crate::{
    discovery::{Discovered, Source, discover, search_roots, user_root},
    external::{ExternalPlugin, Health, RuntimeConfig},
    install::{self, InstallError, Installed, Prepared},
    settings::PluginSettings,
    store::{PluginRecord, StateStore},
};

/// One discovered plugin as the manager shows it.
#[derive(Clone, Debug)]
pub struct PluginStatus {
    pub manifest: Manifest,
    pub dir: PathBuf,
    pub source: Source,
    pub enabled: bool,
    pub granted: Vec<String>,
    /// `None` while disabled.
    pub health: Option<Health>,
}

impl PluginStatus {
    /// Only plugins in the user directory can be uninstalled; system ones
    /// belong to the package manager and development ones to a checkout.
    #[must_use]
    pub fn removable(&self) -> bool {
        self.source == Source::User
    }
}

struct Entry {
    found: Discovered,
    /// `found.dir` with symlinks resolved; changes on every install.
    real_dir: PathBuf,
    record: PluginRecord,
    plugin: Option<Arc<ExternalPlugin>>,
}

pub struct PluginHost {
    config: RuntimeConfig,
    reserved: Vec<String>,
    roots: Vec<(PathBuf, Source)>,
    store: StateStore,
    entries: Mutex<Vec<Entry>>,
    problems: Mutex<Vec<(PathBuf, String)>>,
}

impl PluginHost {
    /// Discovers plugins on the standard search path. `reserved` are the
    /// built-in command ids; `database` is the shared state database.
    #[must_use]
    pub fn new(config: RuntimeConfig, reserved: Vec<String>, database: &Path) -> Self {
        let roots = search_roots(&config.data_dir);
        Self::with_roots(config, reserved, StateStore::open(database), roots)
    }

    #[must_use]
    pub fn with_roots(
        config: RuntimeConfig,
        reserved: Vec<String>,
        store: StateStore,
        roots: Vec<(PathBuf, Source)>,
    ) -> Self {
        install::clean(&user_root(&config.data_dir));
        let host = Self {
            config,
            reserved,
            roots,
            store,
            entries: Mutex::default(),
            problems: Mutex::default(),
        };
        host.reload();
        host
    }

    #[must_use]
    pub fn secrets(&self) -> &Arc<dyn crate::SecretStore> {
        &self.config.secrets
    }

    #[must_use]
    pub fn user_root(&self) -> PathBuf {
        user_root(&self.config.data_dir)
    }

    /// Rediscovers plugins and applies stored state. Running plugins whose
    /// files, grants and enabled flag are unchanged keep their process;
    /// everything else is stopped and, if enabled, replaced.
    pub fn reload(&self) {
        let discovery = discover(&self.roots, &self.reserved);
        let records = self.store.all().unwrap_or_else(|error| {
            warn!(%error, "cannot read plugin state");
            HashMap::default()
        });
        let mut entries = lock(&self.entries);
        let mut old: Vec<Entry> = entries.drain(..).collect();
        for found in discovery.plugins {
            let id = found.manifest.id.clone();
            let record = records.get(&id).cloned().unwrap_or_else(|| {
                // Not installed through Askoala (system package, manual
                // copy, development path): trust the manifest once.
                let record = PluginRecord {
                    enabled: true,
                    granted: found.manifest.capabilities.clone(),
                };
                if let Err(error) = self.store.put(&id, &record) {
                    warn!(plugin = %id, %error, "cannot store plugin state");
                }
                record
            });
            let real_dir = fs::canonicalize(&found.dir).unwrap_or_else(|_| found.dir.clone());
            let reused = old
                .iter()
                .position(|entry| {
                    entry.real_dir == real_dir
                        && entry.found.manifest == found.manifest
                        && entry.record == record
                })
                .map(|index| old.swap_remove(index))
                .and_then(|entry| entry.plugin);
            let plugin = if record.enabled {
                reused.or_else(|| {
                    Some(Arc::new(ExternalPlugin::new(
                        found.dir.clone(),
                        found.manifest.clone(),
                        &record.granted,
                        &self.config,
                    )))
                })
            } else {
                None
            };
            entries.push(Entry {
                found,
                real_dir,
                record,
                plugin,
            });
        }
        // Windows may still hold these; make them stop answering.
        for entry in old {
            if let Some(plugin) = entry.plugin {
                plugin.retire();
            }
        }
        for (dir, problem) in &discovery.problems {
            warn!(dir = %dir.display(), problem, "skipping plugin");
        }
        *lock(&self.problems) = discovery.problems;
    }

    /// Commands of enabled plugins, in discovery and declaration order.
    #[must_use]
    pub fn providers(&self) -> Vec<Arc<dyn Provider>> {
        lock(&self.entries)
            .iter()
            .filter_map(|entry| entry.plugin.clone())
            .flat_map(|plugin| plugin.commands())
            .map(|command| Arc::new(command) as Arc<dyn Provider>)
            .collect()
    }

    #[must_use]
    pub fn statuses(&self) -> Vec<PluginStatus> {
        lock(&self.entries)
            .iter()
            .map(|entry| PluginStatus {
                manifest: entry.found.manifest.clone(),
                dir: entry.found.dir.clone(),
                source: entry.found.source,
                enabled: entry.record.enabled,
                granted: entry.record.granted.clone(),
                health: entry.plugin.as_ref().map(|plugin| plugin.health()),
            })
            .collect()
    }

    /// Directories that were skipped, with the reason.
    #[must_use]
    pub fn problems(&self) -> Vec<(PathBuf, String)> {
        lock(&self.problems).clone()
    }

    fn record(&self, id: &str) -> Result<PluginRecord, String> {
        lock(&self.entries)
            .iter()
            .find(|entry| entry.found.manifest.id == id)
            .map(|entry| entry.record.clone())
            .ok_or_else(|| format!("no plugin {id}"))
    }

    fn update(&self, id: &str, change: impl FnOnce(&mut PluginRecord)) -> Result<(), String> {
        let mut record = self.record(id)?;
        change(&mut record);
        self.store
            .put(id, &record)
            .map_err(|error| format!("cannot store plugin state: {error}"))?;
        self.reload();
        Ok(())
    }

    /// # Errors
    ///
    /// Fails for unknown plugins or when the state cannot be stored.
    pub fn set_enabled(&self, id: &str, enabled: bool) -> Result<(), String> {
        info!(plugin = id, enabled, "changing plugin state");
        self.update(id, |record| record.enabled = enabled)
    }

    /// Grants or revokes one capability the manifest declares; the plugin
    /// restarts with the new grants.
    ///
    /// # Errors
    ///
    /// Fails for unknown plugins, undeclared capabilities or storage errors.
    pub fn set_granted(&self, id: &str, capability: &str, granted: bool) -> Result<(), String> {
        let declared = lock(&self.entries)
            .iter()
            .find(|entry| entry.found.manifest.id == id)
            .is_some_and(|entry| {
                entry
                    .found
                    .manifest
                    .capabilities
                    .iter()
                    .any(|declared| declared == capability)
            });
        if !declared {
            return Err(format!("{id} does not request {capability}"));
        }
        info!(
            plugin = id,
            capability, granted, "changing capability grant"
        );
        self.update(id, |record| {
            record.granted.retain(|existing| existing != capability);
            if granted {
                record.granted.push(capability.to_owned());
            }
        })
    }

    /// # Errors
    ///
    /// Fails when the plugin is unknown or disabled.
    pub fn restart(&self, id: &str) -> Result<(), String> {
        let plugin = lock(&self.entries)
            .iter()
            .find(|entry| entry.found.manifest.id == id)
            .and_then(|entry| entry.plugin.clone())
            .ok_or_else(|| format!("{id} is not enabled"))?;
        plugin.restart();
        Ok(())
    }

    /// The settings form of plugin `id`; `None` when it declares none.
    #[must_use]
    pub fn settings_form(&self, id: &str) -> Option<Form> {
        let entries = lock(&self.entries);
        let entry = entries.iter().find(|entry| entry.found.manifest.id == id)?;
        if entry.found.manifest.settings.is_empty() {
            return None;
        }
        Some(
            PluginSettings::new(&self.config.config_dir, id)
                .form(&entry.found.manifest, self.config.secrets.as_ref()),
        )
    }

    /// Saves settings of plugin `id`; a running plugin is told or restarted.
    ///
    /// # Errors
    ///
    /// Returns messages by field id.
    pub fn save_settings(
        &self,
        id: &str,
        values: &FormValues,
    ) -> Result<(), BTreeMap<String, String>> {
        let (manifest, plugin) = {
            let entries = lock(&self.entries);
            let entry = entries
                .iter()
                .find(|entry| entry.found.manifest.id == id)
                .ok_or_else(|| BTreeMap::from([(String::new(), format!("no plugin {id}"))]))?;
            (entry.found.manifest.clone(), entry.plugin.clone())
        };
        match plugin {
            Some(plugin) => plugin.save_settings(values),
            None => PluginSettings::new(&self.config.config_dir, id).submit(
                &manifest,
                values,
                self.config.secrets.as_ref(),
            ),
        }
    }

    /// Unpacks and validates a package without installing it.
    ///
    /// # Errors
    ///
    /// See [`install::prepare`].
    pub fn prepare(&self, source: &Path) -> Result<Prepared, InstallError> {
        install::prepare(source, &self.user_root(), &self.reserved)
    }

    /// Capabilities the user already granted to the installed `id`.
    #[must_use]
    pub fn granted(&self, id: &str) -> Vec<String> {
        self.store
            .get(id)
            .ok()
            .flatten()
            .map(|record| record.granted)
            .unwrap_or_default()
    }

    /// Installs a prepared package with the given grants. An upgrade keeps
    /// the enabled flag.
    ///
    /// # Errors
    ///
    /// Fails when the files cannot be moved into place.
    pub fn install(&self, prepared: Prepared, granted: Vec<String>) -> Result<Installed, String> {
        let id = prepared.manifest().id.clone();
        let enabled = self
            .store
            .get(&id)
            .ok()
            .flatten()
            .is_none_or(|record| record.enabled);
        let installed = prepared.commit().map_err(|error| error.to_string())?;
        self.store
            .put(&id, &PluginRecord { enabled, granted })
            .map_err(|error| format!("installed, but cannot store its grants: {error}"))?;
        self.reload();
        Ok(installed)
    }

    /// Removes a plugin from the user directory and forgets its state;
    /// `purge` also deletes its private data.
    ///
    /// # Errors
    ///
    /// Fails when the plugin is not in the user directory.
    pub fn uninstall(&self, id: &str, purge: bool) -> Result<(), String> {
        install::uninstall(&self.user_root(), id).map_err(|error| match error {
            InstallError::NotInstalled(_) => format!(
                "{id} is not installed in {}; disable it instead",
                self.user_root().display()
            ),
            other => other.to_string(),
        })?;
        if let Err(error) = self.store.remove(id) {
            warn!(plugin = id, %error, "cannot forget plugin state");
        }
        if purge {
            // Settings and keyring secrets count as the plugin's data.
            if let Err(error) = PluginSettings::new(&self.config.config_dir, id)
                .remove(self.config.secrets.as_ref())
            {
                warn!(plugin = id, %error, "cannot delete plugin settings");
            }
            let data = self.config.data_dir.join("plugin-data").join(id);
            match fs::remove_dir_all(&data) {
                Ok(()) => info!(plugin = id, "deleted plugin data"),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => return Err(format!("cannot delete {}: {error}", data.display())),
            }
        }
        self.reload();
        Ok(())
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}
