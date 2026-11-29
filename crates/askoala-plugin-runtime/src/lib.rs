//! Runs and manages external plugins (`docs/design.md` sections 6 and 8.3).

pub mod discovery;
pub mod external;
pub mod host;
pub mod install;
pub mod sandbox;
pub mod settings;
pub mod storage;
pub mod store;

pub use discovery::{Discovered, Discovery, Source, discover, search_roots, user_root};
pub use external::{ExternalCommand, ExternalPlugin, Health, HostServices, RuntimeConfig};
pub use host::{PluginHost, PluginStatus};
pub use sandbox::{SandboxConfig, SandboxState};
pub use settings::{PluginSettings, SecretStore};
