//! Commands the daemon serves, and the `askoala plugin` CLI.

use std::{
    io::{self, BufRead, Write},
    path::Path,
    sync::{Arc, Mutex},
};

use anyhow::{Context as _, Result, bail};
use askoala_core::{
    AppPaths,
    provider::{CommandInfo, Provider, ProviderSet},
};
use askoala_launch::{AppActivator, LaunchConfig, LaunchProvider};
use askoala_plugin_manager::PluginManager;
use askoala_plugin_runtime::{PluginHost, RuntimeConfig};
use askoala_ui::ShortcutsProvider;
use clap::Subcommand;
use tracing::info;

/// Built-in commands plus external plugins. The plugin part changes at
/// runtime; [`Catalog::provider_set`] builds the routing for new windows.
pub(crate) struct Catalog {
    host: Arc<PluginHost>,
    launch: Arc<LaunchProvider>,
    /// The plugin manager and demo commands.
    builtins: Vec<Arc<dyn Provider>>,
    /// Commands last given to launch, to skip needless index rebuilds.
    indexed: Mutex<Vec<CommandInfo>>,
}

impl Catalog {
    pub(crate) fn new(
        paths: &AppPaths,
        activator: Arc<dyn AppActivator>,
        on_change: Arc<dyn Fn() + Send + Sync>,
    ) -> Self {
        let host = Arc::new(host(paths));
        let mut others: Vec<Arc<dyn Provider>> = vec![Arc::new(ShortcutsProvider)];
        others.extend(askoala_fake_providers::providers());
        let mut builtin_infos = vec![askoala_launch::command_info()];
        builtin_infos.extend(others.iter().map(|provider| provider.info()));
        let manager: Arc<dyn Provider> = Arc::new(PluginManager::new(
            Arc::clone(&host),
            builtin_infos,
            on_change,
        ));
        let mut builtins = vec![manager];
        builtins.extend(others);
        let commands = commands(&builtins, &host);
        let launch = Arc::new(
            LaunchProvider::new(
                LaunchConfig::from_env(paths.database_file()),
                commands.clone(),
            )
            .with_activator(activator),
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
            launch,
            builtins,
            indexed: Mutex::new(commands),
        }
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
    reserved
}

fn host(paths: &AppPaths) -> PluginHost {
    let config = RuntimeConfig {
        host_version: env!("CARGO_PKG_VERSION").to_owned(),
        data_dir: paths.data_dir.clone(),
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
    let host = host(&paths);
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
