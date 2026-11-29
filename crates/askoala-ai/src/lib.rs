//! Built-in AI plugin: unified multi-protocol LLM engine (`client`) +
//! plugin/command-level provider configuration (`config`, `forms`) +
//! built-in AI commands (`ai.chat`, `ai.translate`).

pub mod client;
pub mod commands;
pub mod config;
pub mod forms;

use std::{path::PathBuf, sync::Arc};

use askoala_core::provider::Provider;
use askoala_plugin_runtime::SecretStore;

pub use commands::{
    chat::{AiChat, COMMAND_ID as CHAT_COMMAND_ID},
    providers::{AiProviders, COMMAND_ID as PROVIDERS_COMMAND_ID},
    translate::{AiTranslate, COMMAND_ID as TRANSLATE_COMMAND_ID},
};
pub use config::{ConfigStore, Protocol, ProviderProfile, ResolvedConfig};

/// Optional desktop paste bridge used by AI commands to paste replies directly
/// into the window that was active before Askoala.
pub trait TextPaster: Send + Sync {
    fn target(&self) -> Option<String>;

    /// # Errors
    ///
    /// Returns a message when pasting fails.
    fn paste(&self, text: &str) -> Result<bool, String>;
}

/// Built-in AI plugin bundle holding the shared config store and commands.
pub struct AiPlugin {
    store: ConfigStore,
    providers_cmd: Arc<AiProviders>,
    chat: Arc<AiChat>,
    translate: Arc<AiTranslate>,
}

impl AiPlugin {
    #[must_use]
    pub fn new(
        config_path: PathBuf,
        secrets: Arc<dyn SecretStore>,
        paster: Option<Arc<dyn TextPaster>>,
    ) -> Self {
        let store = ConfigStore::new(config_path, secrets);
        let providers_cmd = Arc::new(AiProviders::new(store.clone()));
        let chat = Arc::new(AiChat::new(store.clone(), paster.clone()));
        let translate = Arc::new(AiTranslate::new(store.clone(), paster));
        Self {
            store,
            providers_cmd,
            chat,
            translate,
        }
    }

    #[must_use]
    pub fn store(&self) -> &ConfigStore {
        &self.store
    }

    #[must_use]
    pub fn providers(&self) -> Vec<Arc<dyn Provider>> {
        vec![
            Arc::clone(&self.chat) as Arc<dyn Provider>,
            Arc::clone(&self.translate) as Arc<dyn Provider>,
            Arc::clone(&self.providers_cmd) as Arc<dyn Provider>,
        ]
    }

    #[must_use]
    pub fn translate(&self) -> &Arc<AiTranslate> {
        &self.translate
    }
}
