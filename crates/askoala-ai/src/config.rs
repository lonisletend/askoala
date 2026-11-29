//! Plugin-level named AI provider profiles and per-command profile selection
//! (`ai.toml`) plus `SecretStore` integration for API keys.
//!
//! Multiple named provider profiles can be maintained at the plugin level; one
//! of them must be selected as the plugin default. Individual commands may
//! optionally select another plugin-configured profile (plus temperature /
//! `max_tokens`) to override the default, and automatically fall back to the
//! plugin default when unset.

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
const LEGACY_PLUGIN_KEY_NAME: &str = "api_key";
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

/// One named provider profile configured at the plugin level.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderProfile {
    pub id: String,
    pub name: String,
    pub protocol: Protocol,
    pub gateway_url: String,
    pub model: String,
    #[serde(default = "default_timeout")]
    pub timeout_seconds: u64,
}

const fn default_timeout() -> u64 {
    DEFAULT_TIMEOUT_SECS
}

/// Legacy v1 `[provider]` block, kept solely to migrate existing `ai.toml` files.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
struct LegacyPluginProvider {
    protocol: Option<Protocol>,
    gateway_url: String,
    model: String,
    timeout_seconds: Option<u64>,
}

/// Optional per-command overrides stored in `[commands.<name>]` of `ai.toml`.
/// Commands can only select among plugin-level profiles (plus optional sampling
/// parameters).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct CommandOverrideConfig {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub profile: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub temperature: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_tokens: Option<u32>,
}

impl CommandOverrideConfig {
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.profile
            .as_deref()
            .is_none_or(|id| id.trim().is_empty())
            && self.temperature.is_none()
            && self.max_tokens.is_none()
    }
}

/// Complete on-disk configuration file (`~/.config/askoala/ai.toml`).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AiConfigFile {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default_profile: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub profiles: Vec<ProviderProfile>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub commands: BTreeMap<String, CommandOverrideConfig>,
    /// Legacy v1 block read for automatic migration; never written back.
    #[serde(default, skip_serializing)]
    provider: Option<LegacyPluginProvider>,
}

impl AiConfigFile {
    #[must_use]
    pub fn find_profile(&self, id: &str) -> Option<&ProviderProfile> {
        self.profiles.iter().find(|profile| profile.id == id)
    }

    #[must_use]
    pub fn default_profile(&self) -> Option<&ProviderProfile> {
        let id = self.default_profile.as_deref()?;
        self.find_profile(id)
    }

    #[must_use]
    pub fn unique_id(&self, name: &str) -> String {
        let base = slugify(name);
        if self.find_profile(&base).is_none() {
            return base;
        }
        for n in 2..=999 {
            let candidate = format!("{base}-{n}");
            if self.find_profile(&candidate).is_none() {
                return candidate;
            }
        }
        format!("{base}-new")
    }
}

fn slugify(name: &str) -> String {
    let mut slug = String::new();
    let mut last_dash = false;
    for ch in name.chars() {
        if ch.is_ascii_alphanumeric() {
            slug.push(ch.to_ascii_lowercase());
            last_dash = false;
        } else if !slug.is_empty() && !last_dash {
            slug.push('-');
            last_dash = true;
        }
    }
    let slug = slug.trim_matches('-').to_owned();
    if slug.is_empty() {
        "profile".to_owned()
    } else {
        slug
    }
}

/// Effective provider configuration resolved for one command or profile.
#[derive(Clone, Debug, PartialEq)]
pub struct ResolvedConfig {
    pub profile_id: String,
    pub profile_name: String,
    pub protocol: Protocol,
    pub gateway_url: String,
    pub model: String,
    pub api_key: Option<String>,
    pub timeout_seconds: u64,
    pub temperature: Option<f32>,
    pub max_tokens: Option<u32>,
    /// True if this command overrides the plugin default profile or sampling settings.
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

    /// Loads `ai.toml`, automatically migrating any legacy v1 `[provider]`
    /// section into a named profile so existing configs keep working seamlessly.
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
        let mut file: AiConfigFile = toml::from_str(&text)
            .map_err(|error| format!("{} is invalid: {}", self.path.display(), error.message()))?;
        self.migrate_legacy(&mut file);
        Ok(file)
    }

    fn migrate_legacy(&self, file: &mut AiConfigFile) {
        let Some(legacy) = file.provider.take() else {
            return;
        };
        if !file.profiles.is_empty() {
            return;
        }
        let Some(protocol) = legacy.protocol else {
            return;
        };
        let gateway_url = legacy.gateway_url.trim().to_owned();
        let model = legacy.model.trim().to_owned();
        if gateway_url.is_empty() || model.is_empty() {
            return;
        }
        let id = "default".to_owned();
        let name = model.clone();
        file.profiles.push(ProviderProfile {
            id: id.clone(),
            name,
            protocol,
            gateway_url,
            model,
            timeout_seconds: legacy
                .timeout_seconds
                .unwrap_or(DEFAULT_TIMEOUT_SECS)
                .clamp(5, 300),
        });
        file.default_profile = Some(id.clone());
        // Copy legacy API key to the profile secret slot if not already present.
        if self.get_profile_api_key(&id).ok().flatten().is_none()
            && let Ok(Some(legacy_key)) = self.secrets.get(SECRET_PLUGIN_ID, LEGACY_PLUGIN_KEY_NAME)
            && !legacy_key.trim().is_empty()
        {
            let _ = self.set_profile_api_key(&id, Some(&legacy_key));
        }
        let _ = self.save(file);
    }

    /// Writes `ai.toml` atomically (temporary file + rename).
    ///
    /// # Errors
    ///
    /// Returns an error if serialization or file writing fails.
    pub fn save(&self, config: &AiConfigFile) -> Result<(), String> {
        let mut cleaned = config.clone();
        cleaned.provider = None;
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
    pub fn profile_secret_key(profile_id: &str) -> String {
        format!("profile.{profile_id}.api_key")
    }

    /// Reads the API key for `profile_id` from `SecretStore`.
    ///
    /// # Errors
    ///
    /// Returns a message when the secret store cannot be read.
    pub fn get_profile_api_key(&self, profile_id: &str) -> Result<Option<String>, String> {
        let key = Self::profile_secret_key(profile_id);
        let value = self
            .secrets
            .get(SECRET_PLUGIN_ID, &key)?
            .filter(|text| !text.trim().is_empty());
        if value.is_some() || profile_id != "default" {
            return Ok(value);
        }
        self.secrets
            .get(SECRET_PLUGIN_ID, LEGACY_PLUGIN_KEY_NAME)
            .map(|v| v.filter(|text| !text.trim().is_empty()))
    }

    /// Saves or deletes the API key for `profile_id` in `SecretStore`.
    ///
    /// # Errors
    ///
    /// Returns a message when the secret store rejects the write.
    pub fn set_profile_api_key(&self, profile_id: &str, value: Option<&str>) -> Result<(), String> {
        let key = Self::profile_secret_key(profile_id);
        self.secrets.set(SECRET_PLUGIN_ID, &key, value)
    }

    /// Sets the active plugin-level default profile.
    ///
    /// # Errors
    ///
    /// Returns an error if `profile_id` does not exist or saving fails.
    pub fn set_default_profile(&self, profile_id: &str) -> Result<String, String> {
        let mut file = self.load()?;
        let Some(profile) = file.find_profile(profile_id).cloned() else {
            return Err(format!("Provider profile {profile_id:?} not found"));
        };
        file.default_profile = Some(profile.id);
        self.save(&file)?;
        Ok(profile.name)
    }

    /// Assigns `profile_id` (or `None` to inherit default) to `command`.
    ///
    /// # Errors
    ///
    /// Returns an error if `profile_id` does not exist or saving fails.
    pub fn set_command_profile(
        &self,
        command: &str,
        profile_id: Option<&str>,
    ) -> Result<Option<String>, String> {
        let mut file = self.load()?;
        let resolved_name = if let Some(id) = profile_id {
            let Some(profile) = file.find_profile(id) else {
                return Err(format!("Provider profile {id:?} not found"));
            };
            Some(profile.name.clone())
        } else {
            None
        };
        let entry = file.commands.entry(command.to_owned()).or_default();
        entry.profile = profile_id.map(str::to_owned);
        self.save(&file)?;
        Ok(resolved_name)
    }

    /// Deletes `profile_id`, its keyring entry, and any command references.
    /// If it was the plugin default, selects the first remaining profile (or
    /// clears `default_profile` if none remain).
    ///
    /// # Errors
    ///
    /// Returns an error if `profile_id` does not exist or saving fails.
    pub fn delete_profile(&self, profile_id: &str) -> Result<String, String> {
        let mut file = self.load()?;
        let Some(pos) = file.profiles.iter().position(|p| p.id == profile_id) else {
            return Err(format!("Provider profile {profile_id:?} not found"));
        };
        let removed = file.profiles.remove(pos);
        for cmd in file.commands.values_mut() {
            if cmd.profile.as_deref() == Some(profile_id) {
                cmd.profile = None;
            }
        }
        if file.default_profile.as_deref() == Some(profile_id) {
            file.default_profile = file.profiles.first().map(|p| p.id.clone());
        }
        self.save(&file)?;
        let _ = self.set_profile_api_key(profile_id, None);
        Ok(removed.name)
    }

    /// Returns why the mandatory plugin-level configuration is incomplete, or
    /// `None` when a valid default profile is ready.
    #[must_use]
    pub fn missing_plugin_reason(&self) -> Option<String> {
        let file = match self.load() {
            Ok(file) => file,
            Err(error) => return Some(error),
        };
        if file.profiles.is_empty() {
            return Some("No AI provider profiles configured yet".to_owned());
        }
        let Some(default) = file.default_profile() else {
            return Some("No default AI provider profile selected".to_owned());
        };
        if !is_local_gateway(&default.gateway_url)
            && self
                .get_profile_api_key(&default.id)
                .ok()
                .flatten()
                .is_none()
        {
            return Some(format!(
                "Default profile “{}” is missing its API Key",
                default.name
            ));
        }
        None
    }

    /// Resolves one specific saved profile into a [`ResolvedConfig`].
    ///
    /// # Errors
    ///
    /// Returns an error if the profile does not exist or is missing its API key.
    pub fn resolve_profile(&self, profile_id: &str) -> Result<ResolvedConfig, String> {
        let file = self.load()?;
        let profile = file
            .find_profile(profile_id)
            .ok_or_else(|| format!("Provider profile {profile_id:?} not found"))?;
        self.build_resolved(profile, None, false)
    }

    /// Resolves effective provider configuration for `command` (e.g. `"chat"`
    /// or `"translate"`). Uses the command's selected plugin profile if valid,
    /// otherwise falls back to the mandatory plugin default profile.
    ///
    /// # Errors
    ///
    /// Returns an error if no plugin default profile is configured or the
    /// selected profile is missing its API key.
    pub fn resolve(&self, command: &str) -> Result<ResolvedConfig, String> {
        let file = self.load()?;
        let override_cfg = file.commands.get(command);
        let cmd_profile = override_cfg
            .and_then(|cfg| cfg.profile.as_deref())
            .and_then(|id| file.find_profile(id));
        let (profile, profile_overridden) = if let Some(profile) = cmd_profile {
            (
                profile,
                file.default_profile.as_deref() != Some(profile.id.as_str()),
            )
        } else {
            let default = file.default_profile().ok_or_else(|| {
                "No default AI provider profile selected — configure one in AI Providers".to_owned()
            })?;
            (default, false)
        };
        let overridden = profile_overridden
            || override_cfg
                .is_some_and(|cfg| cfg.temperature.is_some() || cfg.max_tokens.is_some());
        self.build_resolved(profile, override_cfg, overridden)
    }

    fn build_resolved(
        &self,
        profile: &ProviderProfile,
        override_cfg: Option<&CommandOverrideConfig>,
        overridden: bool,
    ) -> Result<ResolvedConfig, String> {
        let api_key = self.get_profile_api_key(&profile.id)?;
        if api_key.is_none() && !is_local_gateway(&profile.gateway_url) {
            return Err(format!("Profile “{}” is missing an API key", profile.name));
        }
        Ok(ResolvedConfig {
            profile_id: profile.id.clone(),
            profile_name: profile.name.clone(),
            protocol: profile.protocol,
            gateway_url: profile.gateway_url.clone(),
            model: profile.model.clone(),
            api_key,
            timeout_seconds: profile.timeout_seconds.clamp(5, 300),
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
    use std::{collections::BTreeMap, fs, sync::Arc};

    use askoala_plugin_runtime::{SecretStore, settings::MemorySecrets};

    use super::{
        AiConfigFile, CommandOverrideConfig, ConfigStore, Protocol, ProviderProfile,
        is_local_gateway,
    };

    #[test]
    fn manages_multiple_named_profiles_and_command_overrides() {
        let dir = tempfile::tempdir().unwrap();
        let secrets = Arc::new(MemorySecrets::default());
        let store = ConfigStore::new(dir.path().join("ai.toml"), secrets);

        assert!(store.missing_plugin_reason().is_some());

        let mut cfg = AiConfigFile {
            default_profile: Some("openai-fast".to_owned()),
            profiles: vec![
                ProviderProfile {
                    id: "openai-fast".to_owned(),
                    name: "OpenAI Fast".to_owned(),
                    protocol: Protocol::OpenAiChat,
                    gateway_url: "https://api.openai.com/v1".to_owned(),
                    model: "gpt-4o-mini".to_owned(),
                    timeout_seconds: 45,
                },
                ProviderProfile {
                    id: "gemini-flash".to_owned(),
                    name: "Gemini Flash".to_owned(),
                    protocol: Protocol::GoogleGemini,
                    gateway_url: "https://generativelanguage.googleapis.com/v1beta".to_owned(),
                    model: "gemini-2.5-flash".to_owned(),
                    timeout_seconds: 60,
                },
            ],
            commands: BTreeMap::new(),
            provider: None,
        };
        cfg.commands.insert(
            "translate".to_owned(),
            CommandOverrideConfig {
                profile: Some("gemini-flash".to_owned()),
                temperature: Some(0.2),
                max_tokens: None,
            },
        );
        store.save(&cfg).unwrap();
        store
            .set_profile_api_key("openai-fast", Some("sk-openai"))
            .unwrap();
        store
            .set_profile_api_key("gemini-flash", Some("sk-gemini"))
            .unwrap();

        assert!(store.missing_plugin_reason().is_none());

        let chat = store.resolve("chat").unwrap();
        assert_eq!(chat.profile_name, "OpenAI Fast");
        assert_eq!(chat.protocol, Protocol::OpenAiChat);
        assert_eq!(chat.api_key.as_deref(), Some("sk-openai"));
        assert!(!chat.overridden);

        let translate = store.resolve("translate").unwrap();
        assert_eq!(translate.profile_name, "Gemini Flash");
        assert_eq!(translate.protocol, Protocol::GoogleGemini);
        assert_eq!(translate.api_key.as_deref(), Some("sk-gemini"));
        assert!(translate.overridden);

        // Deleting the overridden profile cleanly falls back to plugin default.
        store.delete_profile("gemini-flash").unwrap();
        let translate = store.resolve("translate").unwrap();
        assert_eq!(translate.profile_name, "OpenAI Fast");
        assert_eq!(translate.api_key.as_deref(), Some("sk-openai"));
    }

    #[test]
    fn migrates_legacy_single_provider_config_and_secret() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ai.toml");
        fs::write(
            &path,
            "[provider]\nprotocol = \"openai-chat\"\ngateway_url = \"https://gateway.example.com\"\nmodel = \"deepseek-v4\"\ntimeout_seconds = 90\n",
        )
        .unwrap();
        let secrets = Arc::new(MemorySecrets::default());
        secrets
            .set(super::SECRET_PLUGIN_ID, "api_key", Some("sk-legacy"))
            .unwrap();
        let store = ConfigStore::new(path, secrets);

        let resolved = store.resolve("chat").unwrap();
        assert_eq!(resolved.profile_id, "default");
        assert_eq!(resolved.profile_name, "deepseek-v4");
        assert_eq!(resolved.api_key.as_deref(), Some("sk-legacy"));
        assert_eq!(resolved.timeout_seconds, 90);
    }

    #[test]
    fn local_gateway_does_not_require_api_key() {
        assert!(is_local_gateway("http://localhost:11434/v1"));
        assert!(is_local_gateway("http://127.0.0.1:8000/v1"));
        assert!(is_local_gateway("http://[::1]:11434/v1"));
        assert!(!is_local_gateway("https://api.openai.com/v1"));
    }
}
