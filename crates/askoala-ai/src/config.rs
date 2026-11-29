//! Plugin-level and per-command AI provider configuration (`ai.toml`) plus
//! `SecretStore` integration for API keys.
//!
//! Command-level fields override plugin-level defaults independently; omitting
//! or clearing a command-level field automatically falls back to the plugin
//! default.

use std::{
    collections::BTreeMap,
    fs,
    io::{self, Write as _},
    path::{Path, PathBuf},
    sync::Arc,
};

use askoala_plugin_runtime::SecretStore;
use serde::{Deserialize, Serialize};

/// `SecretStore` namespace used by the built-in AI plugin.
pub const SECRET_PLUGIN_ID: &str = "ai";
pub const PLUGIN_KEY_NAME: &str = "api_key";
pub const DEFAULT_TIMEOUT_SECS: u64 = 60;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum Protocol {
    #[serde(rename = "openai-chat")]
    OpenAiChat,
    #[serde(rename = "openai-responses")]
    OpenAiResponses,
    #[serde(rename = "anthropic-messages")]
    AnthropicMessages,
    #[serde(rename = "google-gemini")]
    GoogleGemini,
}

impl Protocol {
    pub const ALL: [Self; 4] = [
        Self::OpenAiChat,
        Self::OpenAiResponses,
        Self::AnthropicMessages,
        Self::GoogleGemini,
    ];

    #[must_use]
    pub const fn id(self) -> &'static str {
        match self {
            Self::OpenAiChat => "openai-chat",
            Self::OpenAiResponses => "openai-responses",
            Self::AnthropicMessages => "anthropic-messages",
            Self::GoogleGemini => "google-gemini",
        }
    }

    #[must_use]
    pub const fn title(self) -> &'static str {
        match self {
            Self::OpenAiChat => "OpenAI Chat Completions",
            Self::OpenAiResponses => "OpenAI Responses API",
            Self::AnthropicMessages => "Anthropic Messages API",
            Self::GoogleGemini => "Google Gemini API",
        }
    }

    #[must_use]
    pub const fn example_gateway(self) -> &'static str {
        match self {
            Self::OpenAiChat | Self::OpenAiResponses => "https://api.openai.com/v1",
            Self::AnthropicMessages => "https://api.anthropic.com/v1",
            Self::GoogleGemini => "https://generativelanguage.googleapis.com/v1beta",
        }
    }

    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim() {
            "openai-chat" => Some(Self::OpenAiChat),
            "openai-responses" => Some(Self::OpenAiResponses),
            "anthropic-messages" => Some(Self::AnthropicMessages),
            "google-gemini" => Some(Self::GoogleGemini),
            _ => None,
        }
    }
}

/// Plugin-level defaults stored in `[provider]` of `ai.toml`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PluginProviderConfig {
    pub protocol: Option<Protocol>,
    pub gateway_url: String,
    pub model: String,
    pub timeout_seconds: Option<u64>,
}

/// Optional per-command overrides stored in `[commands.<name>]` of `ai.toml`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct CommandOverrideConfig {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub protocol: Option<Protocol>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub gateway_url: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub model: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub temperature: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_tokens: Option<u32>,
}

impl CommandOverrideConfig {
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.protocol.is_none()
            && self.gateway_url.trim().is_empty()
            && self.model.trim().is_empty()
            && self.temperature.is_none()
            && self.max_tokens.is_none()
    }
}

/// Complete on-disk configuration file (`~/.config/askoala/ai.toml`).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AiConfigFile {
    pub provider: PluginProviderConfig,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub commands: BTreeMap<String, CommandOverrideConfig>,
}

/// Effective provider configuration resolved for one command.
#[derive(Clone, Debug, PartialEq)]
pub struct ResolvedConfig {
    pub protocol: Protocol,
    pub gateway_url: String,
    pub model: String,
    pub api_key: Option<String>,
    pub timeout_seconds: u64,
    pub temperature: Option<f32>,
    pub max_tokens: Option<u32>,
    /// True if at least one field came from the command-level override.
    pub overridden: bool,
}

#[derive(Clone)]
pub struct ConfigStore {
    path: PathBuf,
    secrets: Arc<dyn SecretStore>,
}

impl ConfigStore {
    #[must_use]
    pub fn new(path: PathBuf, secrets: Arc<dyn SecretStore>) -> Self {
        Self { path, secrets }
    }

    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    #[must_use]
    pub fn secrets(&self) -> &Arc<dyn SecretStore> {
        &self.secrets
    }

    /// Loads `ai.toml`; a missing file yields empty defaults.
    ///
    /// # Errors
    ///
    /// Returns an error if the file exists but cannot be read or parsed.
    pub fn load(&self) -> Result<AiConfigFile, String> {
        let text = match fs::read_to_string(&self.path) {
            Ok(text) => text,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return Ok(AiConfigFile::default());
            }
            Err(error) => return Err(format!("cannot read {}: {error}", self.path.display())),
        };
        toml::from_str(&text)
            .map_err(|error| format!("{} is invalid: {}", self.path.display(), error.message()))
    }

    /// Writes `ai.toml` atomically (temporary file + rename).
    ///
    /// # Errors
    ///
    /// Returns an error if serialization or file writing fails.
    pub fn save(&self, config: &AiConfigFile) -> Result<(), String> {
        let mut cleaned = config.clone();
        cleaned.commands.retain(|_, cmd| !cmd.is_empty());
        let mut text = String::from(
            "# Askoala AI plugin configuration. API keys are stored in the system keyring.\n\n",
        );
        let body = toml::to_string_pretty(&cleaned).map_err(|error| error.to_string())?;
        text.push_str(&body);
        if let Some(parent) = self.path.parent() {
            fs::create_dir_all(parent).map_err(|error| error.to_string())?;
        }
        let tmp = self.path.with_extension("toml.tmp");
        let mut file = fs::File::create(&tmp).map_err(|error| error.to_string())?;
        file.write_all(text.as_bytes())
            .map_err(|error| error.to_string())?;
        file.sync_all().map_err(|error| error.to_string())?;
        fs::rename(&tmp, &self.path).map_err(|error| error.to_string())
    }

    #[must_use]
    pub fn command_secret_key(command: &str) -> String {
        format!("{command}.api_key")
    }

    /// Reads the plugin-level or command-level API key from `SecretStore`.
    ///
    /// # Errors
    ///
    /// Returns a message when the secret store cannot be read.
    pub fn get_api_key(&self, command: Option<&str>) -> Result<Option<String>, String> {
        let key = command.map_or_else(|| PLUGIN_KEY_NAME.to_owned(), Self::command_secret_key);
        self.secrets
            .get(SECRET_PLUGIN_ID, &key)
            .map(|value| value.filter(|text| !text.trim().is_empty()))
    }

    /// Saves or deletes an API key in `SecretStore`.
    ///
    /// # Errors
    ///
    /// Returns a message when the secret store rejects the write.
    pub fn set_api_key(&self, command: Option<&str>, value: Option<&str>) -> Result<(), String> {
        let key = command.map_or_else(|| PLUGIN_KEY_NAME.to_owned(), Self::command_secret_key);
        self.secrets.set(SECRET_PLUGIN_ID, &key, value)
    }

    /// Checks whether the mandatory plugin-level provider settings are complete.
    #[must_use]
    pub fn missing_plugin_fields(&self) -> Vec<&'static str> {
        let Ok(file) = self.load() else {
            return vec!["ai.toml"];
        };
        let mut missing = Vec::new();
        if file.provider.protocol.is_none() {
            missing.push("Protocol");
        }
        if file.provider.gateway_url.trim().is_empty() {
            missing.push("Gateway URL");
        }
        if file.provider.model.trim().is_empty() {
            missing.push("Model");
        }
        let needs_key = !is_local_gateway(&file.provider.gateway_url);
        let has_key = self.get_api_key(None).ok().flatten().is_some();
        if needs_key && !has_key {
            missing.push("API Key");
        }
        missing
    }

    /// Resolves effective provider configuration for `command` (e.g. `"chat"`
    /// or `"translate"`): command overrides take precedence, falling back
    /// field-by-field to plugin-level defaults.
    ///
    /// # Errors
    ///
    /// Returns an error if plugin-level required configuration is missing or
    /// `ai.toml` / the keyring cannot be read.
    pub fn resolve(&self, command: &str) -> Result<ResolvedConfig, String> {
        let file = self.load()?;
        let override_cfg = file.commands.get(command);

        let cmd_protocol = override_cfg.and_then(|cfg| cfg.protocol);
        let protocol = cmd_protocol
            .or(file.provider.protocol)
            .ok_or_else(|| "AI Provider is not configured (missing protocol)".to_owned())?;

        let cmd_url = override_cfg
            .map(|cfg| cfg.gateway_url.trim())
            .filter(|url| !url.is_empty());
        let gateway_url = cmd_url
            .or_else(|| {
                let url = file.provider.gateway_url.trim();
                (!url.is_empty()).then_some(url)
            })
            .ok_or_else(|| "AI Provider is not configured (missing gateway URL)".to_owned())?
            .to_owned();

        let cmd_model = override_cfg
            .map(|cfg| cfg.model.trim())
            .filter(|model| !model.is_empty());
        let model = cmd_model
            .or_else(|| {
                let model = file.provider.model.trim();
                (!model.is_empty()).then_some(model)
            })
            .ok_or_else(|| "AI Provider is not configured (missing model)".to_owned())?
            .to_owned();

        let cmd_key = self.get_api_key(Some(command))?;
        let plugin_key = self.get_api_key(None)?;
        let api_key = cmd_key.clone().or(plugin_key);

        if api_key.is_none() && !is_local_gateway(&gateway_url) {
            return Err("AI Provider is not configured (missing API key)".to_owned());
        }

        let overridden = cmd_protocol.is_some()
            || cmd_url.is_some()
            || cmd_model.is_some()
            || cmd_key.is_some()
            || override_cfg
                .is_some_and(|cfg| cfg.temperature.is_some() || cfg.max_tokens.is_some());

        Ok(ResolvedConfig {
            protocol,
            gateway_url,
            model,
            api_key,
            timeout_seconds: file
                .provider
                .timeout_seconds
                .unwrap_or(DEFAULT_TIMEOUT_SECS)
                .clamp(5, 300),
            temperature: override_cfg.and_then(|cfg| cfg.temperature),
            max_tokens: override_cfg.and_then(|cfg| cfg.max_tokens),
            overridden,
        })
    }
}

/// Validates a gateway base URL (`http://` or `https://` with a non-empty host).
///
/// # Errors
///
/// Returns a message for the form field.
pub fn validate_gateway_url(url: &str) -> Result<(), String> {
    let url = url.trim();
    let rest = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))
        .ok_or_else(|| "Start Gateway URL with https:// or http://".to_owned())?;
    if url.chars().any(char::is_whitespace) {
        return Err("Gateway URL must not contain spaces".to_owned());
    }
    let host = rest.split(['/', '?', '#']).next().unwrap_or_default();
    if host.is_empty() {
        return Err("Gateway URL needs a host, e.g. https://api.openai.com/v1".to_owned());
    }
    Ok(())
}

/// True for loopback gateways (e.g. Ollama / llama.cpp / vLLM) where an API
/// key is typically optional.
#[must_use]
pub fn is_local_gateway(url: &str) -> bool {
    let Some(rest) = url
        .trim()
        .strip_prefix("http://")
        .or_else(|| url.trim().strip_prefix("https://"))
    else {
        return false;
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    let host = if let Some(bracketed) = authority.strip_prefix('[') {
        bracketed.split(']').next().unwrap_or_default()
    } else {
        authority.split(':').next().unwrap_or_default()
    };
    matches!(host, "localhost" | "127.0.0.1" | "::1")
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use askoala_plugin_runtime::settings::MemorySecrets;

    use super::{
        AiConfigFile, CommandOverrideConfig, ConfigStore, PluginProviderConfig, Protocol,
        is_local_gateway,
    };

    #[test]
    fn command_override_falls_back_field_by_field_to_plugin_defaults() {
        let dir = tempfile::tempdir().unwrap();
        let secrets = Arc::new(MemorySecrets::default());
        let store = ConfigStore::new(dir.path().join("ai.toml"), secrets);

        assert_eq!(
            store.missing_plugin_fields(),
            ["Protocol", "Gateway URL", "Model", "API Key"]
        );

        let mut cfg = AiConfigFile {
            provider: PluginProviderConfig {
                protocol: Some(Protocol::OpenAiChat),
                gateway_url: "https://api.openai.com/v1".to_owned(),
                model: "gpt-4o-mini".to_owned(),
                timeout_seconds: Some(45),
            },
            commands: std::collections::BTreeMap::new(),
        };
        cfg.commands.insert(
            "translate".to_owned(),
            CommandOverrideConfig {
                protocol: Some(Protocol::GoogleGemini),
                gateway_url: "https://generativelanguage.googleapis.com/v1beta".to_owned(),
                model: "gemini-2.5-flash".to_owned(),
                temperature: Some(0.2),
                max_tokens: None,
            },
        );
        store.save(&cfg).unwrap();
        store.set_api_key(None, Some("sk-plugin")).unwrap();
        store
            .set_api_key(Some("translate"), Some("gemini-key"))
            .unwrap();

        assert!(store.missing_plugin_fields().is_empty());

        let chat = store.resolve("chat").unwrap();
        assert_eq!(chat.protocol, Protocol::OpenAiChat);
        assert_eq!(chat.model, "gpt-4o-mini");
        assert_eq!(chat.api_key.as_deref(), Some("sk-plugin"));
        assert!(!chat.overridden);

        let translate = store.resolve("translate").unwrap();
        assert_eq!(translate.protocol, Protocol::GoogleGemini);
        assert_eq!(translate.model, "gemini-2.5-flash");
        assert_eq!(translate.api_key.as_deref(), Some("gemini-key"));
        assert!(translate.overridden);

        // Clearing command API key falls back to plugin key.
        store.set_api_key(Some("translate"), None).unwrap();
        let translate = store.resolve("translate").unwrap();
        assert_eq!(translate.api_key.as_deref(), Some("sk-plugin"));
    }

    #[test]
    fn local_gateway_does_not_require_api_key() {
        assert!(is_local_gateway("http://localhost:11434/v1"));
        assert!(is_local_gateway("http://127.0.0.1:8000/v1"));
        assert!(is_local_gateway("http://[::1]:11434/v1"));
        assert!(!is_local_gateway("https://api.openai.com/v1"));
    }
}
