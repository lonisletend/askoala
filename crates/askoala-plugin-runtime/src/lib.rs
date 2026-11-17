//! Runs external plugins (`docs/design.md` section 6.3).

pub mod discovery;
pub mod external;
pub mod storage;

use std::sync::Arc;

use askoala_core::provider::Provider;

pub use discovery::{Discovered, Discovery, discover, search_roots};
pub use external::{ExternalPlugin, RuntimeConfig};

/// Discovers plugins and wraps each in an [`ExternalPlugin`]. Ids in
/// `reserved` belong to built-in commands and are refused.
#[must_use]
pub fn load_plugins(
    config: &RuntimeConfig,
    reserved: &[String],
) -> (Vec<Arc<dyn Provider>>, Discovery) {
    let discovery = discover(&search_roots(&config.data_dir), reserved);
    let providers = discovery
        .plugins
        .iter()
        .map(|found| {
            Arc::new(ExternalPlugin::new(
                found.dir.clone(),
                found.manifest.clone(),
                config,
            )) as Arc<dyn Provider>
        })
        .collect();
    (providers, discovery)
}
