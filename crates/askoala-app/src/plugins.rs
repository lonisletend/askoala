//! Commands the daemon serves, and the `askoala plugin` CLI.

use std::{
    io::{self, BufRead, Write},
    path::Path,
    sync::{Arc, Mutex},
};

use anyhow::{Context as _, Result, bail};
use askoala_ai::{AiPlugin, TextPaster};
use askoala_calc::Calculator;
use askoala_clip_stack::{ClipConfig, ClipStack, Limits, Paster};
use askoala_core::{
    AppConfig, AppPaths, ClipboardConfig, PluginsConfig,
    provider::{CommandInfo, Provider, ProviderSet},
};
use askoala_launch::{AppActivator, LaunchConfig, LaunchProvider};
use askoala_platform_linux::{
    CLIPBOARD_CAPABILITY, GnomeExtension, PASTE_CAPABILITY, SELECTION_CAPABILITY,
};
use askoala_plugin_manager::PluginManager;
use askoala_plugin_runtime::{
    HostServices, PluginHost, RuntimeConfig, SandboxConfig, SecretStore,
    settings::{FileSecrets, UnavailableSecrets},
};
use askoala_quicklinks::{QuickLinks, UriOpener};
use askoala_ui::ShortcutsProvider;
use clap::Subcommand;
use tracing::{info, warn};

/// Built-in commands plus external plugins. The plugin part changes at
/// runtime; [`Catalog::provider_set`] builds the routing for new windows.
pub(crate) struct Catalog {
    host: Arc<PluginHost>,
    clip_stack: Arc<ClipStack>,
    ai: Arc<AiPlugin>,
    launch: Arc<LaunchProvider>,
    /// The plugin manager and demo commands.
    builtins: Vec<Arc<dyn Provider>>,
    /// Commands last given to launch, to skip needless index rebuilds.
    indexed: Mutex<Vec<CommandInfo>>,
}

impl Catalog {
    pub(crate) fn new(
        paths: &AppPaths,
        clipboard: &ClipboardConfig,
        plugins: &PluginsConfig,
        platform: Platform,
        on_change: Arc<dyn Fn() + Send + Sync>,
    ) -> Self {
        let secrets = secret_store(paths, plugins);
        let clip_stack = Arc::new(
            ClipStack::new(
                &paths.state_dir.join("clipboard.sqlite"),
                clip_config(clipboard),
            )
            .with_paster(platform.paster),
        );
        let quicklinks = Arc::new(
            QuickLinks::new(paths.config_dir.join("quicklinks.toml"), platform.opener)
                .with_favicon_dir(paths.cache_dir.join("favicons")),
        );
        let ai = Arc::new(AiPlugin::new(
            paths.config_dir.join("ai.toml"),
            Arc::clone(&secrets),
            Some(Arc::clone(&platform.text_paster)),
        ));
        let services: Arc<dyn HostServices> = Arc::new(crate::host_services::AppHostServices::new(
            ai.store().clone(),
            Arc::clone(&platform.text_paster),
        ));
        let host = Arc::new(host_with_services(paths, plugins, secrets, Some(services)));
        let mut others: Vec<Arc<dyn Provider>> = vec![
            Arc::clone(&clip_stack) as Arc<dyn Provider>,
            Arc::clone(&quicklinks) as Arc<dyn Provider>,
            Arc::new(ShortcutsProvider),
            Arc::new(crate::themes::ThemesProvider::new(platform.themes)),
            platform.settings,
        ];
        others.extend(ai.providers());
        others.extend(askoala_fake_providers::providers());
        let mut builtin_infos = vec![askoala_launch::command_info()];
        builtin_infos.extend(others.iter().map(|provider| provider.info()));
        let watched = Arc::clone(&clip_stack);
        let sandbox = sandbox_config(plugins);
        let secrets = host.secrets().describe();
        let manager: Arc<dyn Provider> = Arc::new(
            PluginManager::new(Arc::clone(&host), builtin_infos, on_change).with_integrations(
                Arc::new(move || integration_status(&sandbox, &secrets, watched.is_watching())),
            ),
        );
        let mut builtins = vec![manager];
        builtins.extend(others);
        let commands = commands(&builtins, &host);
        let launch = Arc::new(
            LaunchProvider::new(
                LaunchConfig::from_env(paths.database_file()),
                commands.clone(),
            )
            .with_activator(platform.activator)
            .with_source(Arc::new(Calculator))
            .with_source(quicklinks),
        );
        for status in host.statuses() {
            info!(
                id = %status.manifest.id,
                enabled = status.enabled,
                dir = %status.dir.display(),
                "found plugin"
            );
        }
        Self {
            host,
            clip_stack,
            ai,
            launch,
            builtins,
            indexed: Mutex::new(commands),
        }
    }

    pub(crate) fn clip_stack(&self) -> &Arc<ClipStack> {
        &self.clip_stack
    }

    pub(crate) fn ai(&self) -> &Arc<AiPlugin> {
        &self.ai
    }

    /// Rediscovers plugins, e.g. after `askoala plugin install`.
    pub(crate) fn reload(&self) {
        self.host.reload();
    }

    pub(crate) fn provider_set(&self) -> Arc<ProviderSet> {
        let plugins = self.host.providers();
        let commands = commands(&self.builtins, &self.host);
        if let Ok(mut indexed) = self.indexed.lock()
            && *indexed != commands
        {
            self.launch.set_commands(commands.clone());
            *indexed = commands;
        }
        let mut providers: Vec<Arc<dyn Provider>> =
            vec![Arc::clone(&self.launch) as Arc<dyn Provider>];
        providers.extend(self.builtins.iter().cloned());
        providers.extend(plugins);
        Arc::new(ProviderSet::new(askoala_launch::COMMAND_ID, providers))
    }
}

pub(crate) fn clip_config(clipboard: &ClipboardConfig) -> ClipConfig {
    ClipConfig {
        record: clipboard.record,
        limits: Limits {
            max_items: clipboard.max_items,
            retention_secs: i64::from(clipboard.retention_days) * 86_400,
            max_item_bytes: clipboard.max_item_bytes,
        },
        skip_secrets: clipboard.skip_secrets,
        exclude_apps: clipboard.exclude_apps.clone(),
    }
}

/// Desktop shell integrations the built-in commands use.
pub(crate) struct Platform {
    pub activator: Arc<dyn AppActivator>,
    pub paster: Arc<dyn Paster>,
    pub text_paster: Arc<dyn TextPaster>,
    pub opener: Arc<dyn UriOpener>,
    pub themes: Arc<crate::themes::ThemeState>,
    pub settings: Arc<dyn Provider>,
}

/// Rows for the plugin manager's "Desktop Integration" entry.
fn integration_status(
    sandbox: &SandboxConfig,
    secrets: &str,
    watching: bool,
) -> Vec<(String, String)> {
    let extension = GnomeExtension::connect();
    let has = |capability: &str| {
        extension
            .as_ref()
            .is_ok_and(|extension| extension.has_capability(capability))
    };
    let row = |name: &str, state: &str| (name.to_owned(), state.to_owned());
    vec![
        match &extension {
            Ok(extension) => row(
                "Extension",
                &format!(
                    "protocol {}: {}",
                    extension.protocol_version(),
                    extension.capabilities().join(", ")
                ),
            ),
            Err(error) => row("Extension", &format!("unavailable ({error})")),
        },
        row(
            "Clipboard",
            match (watching, has(CLIPBOARD_CAPABILITY)) {
                (true, _) => "recording",
                (false, true) => "not recording (daemon not supervised)",
                (false, false) => "not recording (no clipboard-v1)",
            },
        ),
        row(
            "Paste",
            if has(PASTE_CAPABILITY) {
                "into the previous window"
            } else {
                "copy only"
            },
        ),
        row(
            "Selection",
            if has(SELECTION_CAPABILITY) {
                "primary selection + clipboard fallback"
            } else {
                "unavailable (no selection-v1)"
            },
        ),
        row(
            "Plugin sandbox",
            &askoala_plugin_runtime::sandbox::state(sandbox).describe(),
        ),
        row("Plugin secrets", secrets),
    ]
}

/// Commands launch offers next to applications.
fn commands(builtins: &[Arc<dyn Provider>], host: &PluginHost) -> Vec<CommandInfo> {
    builtins
        .iter()
        .cloned()
        .chain(host.providers())
        .map(|provider| provider.info())
        .collect()
}

/// Ids external plugins may not take.
fn reserved() -> Vec<String> {
    let mut reserved: Vec<String> = askoala_fake_providers::providers()
        .iter()
        .map(|provider| provider.info().id)
        .collect();
    reserved.push(askoala_launch::COMMAND_ID.to_owned());
    reserved.push(askoala_plugin_manager::COMMAND_ID.to_owned());
    reserved.push(askoala_ui::SHORTCUTS_COMMAND_ID.to_owned());
    reserved.push(askoala_clip_stack::COMMAND_ID.to_owned());
    reserved.push(askoala_quicklinks::COMMAND_ID.to_owned());
    reserved.push(crate::themes::COMMAND_ID.to_owned());
    reserved.push(crate::settings::COMMAND_ID.to_owned());
    reserved
}

pub(crate) fn sandbox_config(plugins: &PluginsConfig) -> SandboxConfig {
    SandboxConfig {
        allow_unsandboxed: plugins.allow_unsandboxed,
        memory_max: plugins.memory_max.clone(),
        tasks_max: plugins.tasks_max,
        enabled: true,
    }
}

/// The system keyring, else the opt-in plain-text file, else a store that
/// refuses secrets and says why.
pub(crate) fn secret_store(paths: &AppPaths, plugins: &PluginsConfig) -> Arc<dyn SecretStore> {
    match askoala_platform_linux::keyring::Keyring::connect() {
        Ok(keyring) => Arc::new(keyring),
        Err(reason) if plugins.allow_plaintext_secrets => {
            warn!(%reason, "no keyring; plugin secrets are stored in plain text");
            Arc::new(FileSecrets::new(paths.state_dir.join("plugin-secrets")))
        }
        Err(reason) => Arc::new(UnavailableSecrets(reason)),
    }
}

fn host(paths: &AppPaths, plugins: &PluginsConfig) -> PluginHost {
    host_with_services(paths, plugins, secret_store(paths, plugins), None)
}

fn host_with_services(
    paths: &AppPaths,
    plugins: &PluginsConfig,
    secrets: Arc<dyn SecretStore>,
    services: Option<Arc<dyn HostServices>>,
) -> PluginHost {
    let config = RuntimeConfig {
        host_version: env!("CARGO_PKG_VERSION").to_owned(),
        data_dir: paths.data_dir.clone(),
        config_dir: paths.config_dir.clone(),
        sandbox: sandbox_config(plugins),
        secrets,
        services,
    };
    PluginHost::new(config, reserved(), &paths.database_file())
}

#[derive(Clone, Debug, Eq, PartialEq, Subcommand)]
pub(crate) enum PluginCommand {
    /// List plugins with source, state and granted capabilities.
    List,
    /// Install or upgrade from a plugin directory or `.tar.gz`.
    Install {
        package: std::path::PathBuf,
        /// Grant the requested capabilities without asking.
        #[arg(long, short = 'y')]
        yes: bool,
    },
    /// Remove a plugin installed in the user plugin directory.
    Uninstall {
        id: String,
        /// Also delete the plugin's private data.
        #[arg(long)]
        purge: bool,
    },
    Enable {
        id: String,
    },
    Disable {
        id: String,
    },
}

pub(crate) fn run(command: PluginCommand) -> Result<()> {
    let paths = AppPaths::discover().context("failed to initialize XDG paths")?;
    let (config, _) = AppConfig::load_or_default(&paths);
    let host = host(&paths, &config.plugins);
    match command {
        PluginCommand::List => {
            for status in host.statuses() {
                println!(
                    "{}\t{}\t{}\t{}\tgranted={}\t{}",
                    status.manifest.id,
                    status.manifest.version,
                    if status.enabled {
                        "enabled"
                    } else {
                        "disabled"
                    },
                    status.source.label(),
                    status.granted.join(","),
                    status.dir.display()
                );
            }
            for (dir, problem) in host.problems() {
                println!("problem\t{}\t{problem}", dir.display());
            }
            return Ok(());
        }
        PluginCommand::Install { package, yes } => install(&host, &package, yes)?,
        PluginCommand::Uninstall { id, purge } => {
            host.uninstall(&id, purge).map_err(anyhow::Error::msg)?;
            println!(
                "Uninstalled {id}{}",
                if purge {
                    " and deleted its data"
                } else {
                    "; its data was kept"
                }
            );
        }
        PluginCommand::Enable { id } => {
            host.set_enabled(&id, true).map_err(anyhow::Error::msg)?;
            println!("Enabled {id}");
        }
        PluginCommand::Disable { id } => {
            host.set_enabled(&id, false).map_err(anyhow::Error::msg)?;
            println!("Disabled {id}");
        }
    }
    match crate::dbus::reload_plugins() {
        Ok(true) => println!("The running daemon reloaded its plugins."),
        Ok(false) => {}
        Err(error) => eprintln!("askoala: could not notify the daemon: {error:#}"),
    }
    Ok(())
}

fn install(host: &PluginHost, package: &Path, yes: bool) -> Result<()> {
    let prepared = host
        .prepare(package)
        .with_context(|| format!("cannot install {}", package.display()))?;
    let manifest = prepared.manifest().clone();
    let previous = host.granted(&manifest.id);
    // Upgrades keep earlier grants and only ask about new capabilities.
    let new: Vec<String> = manifest
        .capabilities
        .iter()
        .filter(|capability| !previous.contains(capability))
        .cloned()
        .collect();
    println!(
        "{} {} ({}) from {}",
        manifest.name,
        manifest.version,
        manifest.id,
        package.display()
    );
    let mut granted: Vec<String> = manifest
        .capabilities
        .iter()
        .filter(|capability| previous.contains(capability))
        .cloned()
        .collect();
    if !new.is_empty() {
        println!("It requests: {}", new.join(", "));
        if yes || confirm("Grant these capabilities?")? {
            granted.extend(new);
        } else {
            bail!("installation cancelled");
        }
    }
    let installed = host
        .install(prepared, granted)
        .map_err(anyhow::Error::msg)?;
    match installed.previous {
        Some(previous) => println!("Upgraded {} from {previous}", manifest.id),
        None => println!("Installed {} into {}", manifest.id, installed.dir.display()),
    }
    Ok(())
}

fn confirm(question: &str) -> Result<bool> {
    print!("{question} [y/N] ");
    io::stdout().flush()?;
    let mut answer = String::new();
    if io::stdin().lock().read_line(&mut answer)? == 0 {
        bail!("no answer on stdin; pass --yes to grant without asking");
    }
    Ok(matches!(answer.trim(), "y" | "Y" | "yes"))
}
