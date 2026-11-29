//! Per-plugin settings declared as `[[settings]]` in `plugin.toml`
//! (`docs/design.md` section 6.6).
//!
//! Plain values live in `$XDG_CONFIG_HOME/askoala/plugins/<id>.toml`, which
//! the user may edit. Secrets go to a [`SecretStore`], normally the system
//! keyring; they are only ever handed to the plugin that declared them.

use std::{
    collections::{BTreeMap, HashMap},
    fmt::Debug,
    fs,
    io::ErrorKind,
    os::unix::fs::{OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
    sync::{Mutex, MutexGuard},
};

use askoala_core::view::{FieldKind, FieldValue, Form, FormField, FormValues, SelectOption};
use askoala_protocol::manifest::{Manifest, SettingKind, SettingSpec};
use serde_json::{Map, Value};

/// Form id of the host-rendered settings form of every plugin.
pub const SETTINGS_FORM: &str = "askoala:settings";
/// Action id the host adds to plugin items.
pub const SETTINGS_ACTION: &str = "askoala:settings";

/// Where secret settings are kept.
pub trait SecretStore: Send + Sync + Debug {
    /// Shown in the settings form and diagnostics, e.g. "GNOME Keyring".
    fn describe(&self) -> String;

    /// # Errors
    ///
    /// Returns a message when the store cannot be read.
    fn get(&self, plugin: &str, key: &str) -> Result<Option<String>, String>;

    /// Stores `value`, or deletes the entry for `None`.
    ///
    /// # Errors
    ///
    /// Returns a message when the store refuses or is unavailable.
    fn set(&self, plugin: &str, key: &str, value: Option<&str>) -> Result<(), String>;

    /// Deletes every secret of `plugin`.
    ///
    /// # Errors
    ///
    /// Returns a message when the store cannot be changed.
    fn delete_plugin(&self, plugin: &str) -> Result<(), String>;
}

/// Refuses to store secrets, e.g. when no keyring is running.
#[derive(Debug)]
pub struct UnavailableSecrets(pub String);

impl SecretStore for UnavailableSecrets {
    fn describe(&self) -> String {
        format!("unavailable ({})", self.0)
    }

    fn get(&self, _plugin: &str, _key: &str) -> Result<Option<String>, String> {
        Ok(None)
    }

    fn set(&self, _plugin: &str, _key: &str, value: Option<&str>) -> Result<(), String> {
        match value {
            None => Ok(()),
            Some(_) => Err(format!(
                "Secrets cannot be saved: {}. Start the GNOME keyring, or allow plain-text \
                 secrets in Askoala Settings.",
                self.0
            )),
        }
    }

    fn delete_plugin(&self, _plugin: &str) -> Result<(), String> {
        Ok(())
    }
}

/// Keeps secrets in memory; for tests.
#[derive(Debug, Default)]
pub struct MemorySecrets(Mutex<HashMap<(String, String), String>>);

impl MemorySecrets {
    fn lock(&self) -> MutexGuard<'_, HashMap<(String, String), String>> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

impl SecretStore for MemorySecrets {
    fn describe(&self) -> String {
        "memory".to_owned()
    }

    fn get(&self, plugin: &str, key: &str) -> Result<Option<String>, String> {
        Ok(self
            .lock()
            .get(&(plugin.to_owned(), key.to_owned()))
            .cloned())
    }

    fn set(&self, plugin: &str, key: &str, value: Option<&str>) -> Result<(), String> {
        let entry = (plugin.to_owned(), key.to_owned());
        match value {
            Some(value) => self.lock().insert(entry, value.to_owned()),
            None => self.lock().remove(&entry),
        };
        Ok(())
    }

    fn delete_plugin(&self, plugin: &str) -> Result<(), String> {
        self.lock().retain(|(owner, _), _| owner != plugin);
        Ok(())
    }
}

/// Plain-text secrets in one 0600 file per plugin; only used when the user
/// allows it because no keyring is available.
#[derive(Debug)]
pub struct FileSecrets {
    dir: PathBuf,
    lock: Mutex<()>,
}

impl FileSecrets {
    #[must_use]
    pub fn new(dir: PathBuf) -> Self {
        Self {
            dir,
            lock: Mutex::new(()),
        }
    }

    fn path(&self, plugin: &str) -> PathBuf {
        self.dir.join(format!("{plugin}.toml"))
    }

    fn read(&self, plugin: &str) -> Result<BTreeMap<String, String>, String> {
        match fs::read_to_string(self.path(plugin)) {
            Ok(text) => toml::from_str(&text).map_err(|error| error.to_string()),
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(BTreeMap::new()),
            Err(error) => Err(error.to_string()),
        }
    }
}

impl SecretStore for FileSecrets {
    fn describe(&self) -> String {
        format!("plain-text file in {}", self.dir.display())
    }

    fn get(&self, plugin: &str, key: &str) -> Result<Option<String>, String> {
        Ok(self.read(plugin)?.remove(key))
    }

    fn set(&self, plugin: &str, key: &str, value: Option<&str>) -> Result<(), String> {
        let _guard = self
            .lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut values = self.read(plugin)?;
        match value {
            Some(value) => values.insert(key.to_owned(), value.to_owned()),
            None => values.remove(key),
        };
        fs::create_dir_all(&self.dir).map_err(|error| error.to_string())?;
        let _ = fs::set_permissions(&self.dir, fs::Permissions::from_mode(0o700));
        let path = self.path(plugin);
        let text = toml::to_string(&values).map_err(|error| error.to_string())?;
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&path)
            .map_err(|error| error.to_string())?;
        std::io::Write::write_all(&mut file, text.as_bytes()).map_err(|error| error.to_string())
    }

    fn delete_plugin(&self, plugin: &str) -> Result<(), String> {
        match fs::remove_file(self.path(plugin)) {
            Err(error) if error.kind() != ErrorKind::NotFound => Err(error.to_string()),
            _ => Ok(()),
        }
    }
}

/// Settings of one plugin.
#[derive(Clone, Debug)]
pub struct PluginSettings {
    id: String,
    file: PathBuf,
}

/// What the form shows for a secret that has a value.
const SAVED_SECRET: &str = "Saved — leave empty to keep, type a space to clear";

impl PluginSettings {
    #[must_use]
    pub fn new(config_dir: &Path, id: &str) -> Self {
        Self {
            id: id.to_owned(),
            file: config_dir.join("plugins").join(format!("{id}.toml")),
        }
    }

    #[must_use]
    pub fn file(&self) -> &Path {
        &self.file
    }

    fn stored(&self) -> toml::Table {
        fs::read_to_string(&self.file)
            .ok()
            .and_then(|text| text.parse::<toml::Table>().ok())
            .unwrap_or_default()
    }

    /// Every declared setting: the stored value, else the default. Secrets
    /// are looked up in `secrets`; missing ones are left out.
    #[must_use]
    pub fn values(&self, manifest: &Manifest, secrets: &dyn SecretStore) -> Map<String, Value> {
        let stored = self.stored();
        manifest
            .settings
            .iter()
            .filter_map(|spec| {
                let value = match &spec.kind {
                    SettingKind::Secret { .. } => {
                        Value::String(secrets.get(&self.id, &spec.id).ok().flatten()?)
                    }
                    kind => stored
                        .get(&spec.id)
                        .and_then(|value| from_toml(kind, value))
                        .unwrap_or_else(|| default(kind)),
                };
                Some((spec.id.clone(), value))
            })
            .collect()
    }

    /// Titles of required settings without a value.
    #[must_use]
    pub fn missing(&self, manifest: &Manifest, secrets: &dyn SecretStore) -> Vec<String> {
        let values = self.values(manifest, secrets);
        manifest
            .settings
            .iter()
            .filter(|spec| spec.required)
            .filter(|spec| match values.get(&spec.id) {
                None | Some(Value::Null) => true,
                Some(Value::String(text)) => text.trim().is_empty(),
                Some(_) => false,
            })
            .map(|spec| spec.title.clone())
            .collect()
    }

    /// The host-rendered settings form.
    #[must_use]
    pub fn form(&self, manifest: &Manifest, secrets: &dyn SecretStore) -> Form {
        let values = self.values(manifest, secrets);
        let fields = manifest
            .settings
            .iter()
            .map(|spec| field(spec, values.get(&spec.id)))
            .collect();
        Form {
            id: SETTINGS_FORM.to_owned(),
            title: format!("{} Settings", manifest.name),
            description: manifest
                .settings
                .iter()
                .any(|spec| matches!(spec.kind, SettingKind::Secret { .. }))
                .then(|| format!("Secrets are stored in {}.", secrets.describe())),
            fields,
            submit_title: "Save".to_owned(),
            destructive: false,
            ..Form::default()
        }
    }

    /// Validates and stores a submitted settings form.
    ///
    /// # Errors
    ///
    /// Returns messages by field id (`""` for the whole form).
    pub fn submit(
        &self,
        manifest: &Manifest,
        values: &FormValues,
        secrets: &dyn SecretStore,
    ) -> Result<(), BTreeMap<String, String>> {
        let mut errors = BTreeMap::new();
        let mut stored = self.stored();
        let mut secret_changes = Vec::new();
        for spec in &manifest.settings {
            let input = values.get(&spec.id);
            let text = input.map(FieldValue::as_text).unwrap_or_default();
            match &spec.kind {
                SettingKind::Secret { .. } => {
                    // Empty keeps the saved secret; whitespace only clears it.
                    if text.is_empty() {
                        let saved = secrets.get(&self.id, &spec.id).ok().flatten();
                        if spec.required && saved.is_none() {
                            errors.insert(spec.id.clone(), format!("{} is required", spec.title));
                        }
                    } else if text.trim().is_empty() {
                        if spec.required {
                            errors.insert(spec.id.clone(), format!("{} is required", spec.title));
                        } else {
                            secret_changes.push((spec.id.clone(), None));
                        }
                    } else {
                        secret_changes.push((spec.id.clone(), Some(text.trim().to_owned())));
                    }
                }
                SettingKind::Text { .. } | SettingKind::Select { .. } => {
                    let text = text.trim();
                    if spec.required && text.is_empty() {
                        errors.insert(spec.id.clone(), format!("{} is required", spec.title));
                    } else if let SettingKind::Select { options, .. } = &spec.kind
                        && !text.is_empty()
                        && !options.iter().any(|option| option.value == text)
                    {
                        errors.insert(spec.id.clone(), "Choose one of the options".to_owned());
                    } else {
                        stored.insert(spec.id.clone(), toml::Value::String(text.to_owned()));
                    }
                }
                SettingKind::Number { min, max, .. } => {
                    let text = text.trim();
                    if text.is_empty() {
                        if spec.required {
                            errors.insert(spec.id.clone(), format!("{} is required", spec.title));
                        } else {
                            stored.remove(&spec.id);
                        }
                        continue;
                    }
                    match text.parse::<i64>() {
                        Ok(number)
                            if min.is_none_or(|min| number >= min)
                                && max.is_none_or(|max| number <= max) =>
                        {
                            stored.insert(spec.id.clone(), toml::Value::Integer(number));
                        }
                        Ok(_) => {
                            errors.insert(
                                spec.id.clone(),
                                format!(
                                    "Enter a number from {} to {}",
                                    min.map_or_else(|| "any".to_owned(), |min| min.to_string()),
                                    max.map_or_else(|| "any".to_owned(), |max| max.to_string())
                                ),
                            );
                        }
                        Err(_) => {
                            errors.insert(spec.id.clone(), "Enter a whole number".to_owned());
                        }
                    }
                }
                SettingKind::Checkbox { .. } => {
                    let checked = input.is_some_and(FieldValue::as_bool);
                    stored.insert(spec.id.clone(), toml::Value::Boolean(checked));
                }
            }
        }
        if !errors.is_empty() {
            return Err(errors);
        }
        for (key, value) in secret_changes {
            secrets
                .set(&self.id, &key, value.as_deref())
                .map_err(|error| BTreeMap::from([(key.clone(), error)]))?;
        }
        self.write(&stored)
            .map_err(|error| BTreeMap::from([(String::new(), error)]))
    }

    fn write(&self, table: &toml::Table) -> Result<(), String> {
        if let Some(parent) = self.file.parent() {
            fs::create_dir_all(parent).map_err(|error| error.to_string())?;
        }
        let text = format!(
            "# Settings of the {} plugin. Secrets are not kept here.\n{}",
            self.id,
            toml::to_string(table).map_err(|error| error.to_string())?
        );
        let temporary = self.file.with_extension("toml.tmp");
        fs::write(&temporary, text).map_err(|error| error.to_string())?;
        fs::rename(&temporary, &self.file).map_err(|error| error.to_string())
    }

    /// Deletes the settings file and the plugin's secrets.
    ///
    /// # Errors
    ///
    /// Returns a message when either cannot be removed.
    pub fn remove(&self, secrets: &dyn SecretStore) -> Result<(), String> {
        secrets.delete_plugin(&self.id)?;
        match fs::remove_file(&self.file) {
            Err(error) if error.kind() != ErrorKind::NotFound => Err(error.to_string()),
            _ => Ok(()),
        }
    }
}

fn default(kind: &SettingKind) -> Value {
    match kind {
        SettingKind::Text { default, .. } | SettingKind::Select { default, .. } => {
            Value::String(default.clone())
        }
        SettingKind::Number { default, .. } => default.map_or(Value::Null, Value::from),
        SettingKind::Checkbox { default } => Value::Bool(*default),
        SettingKind::Secret { .. } => Value::Null,
    }
}

/// A stored value of the right type; anything else falls back to the default.
fn from_toml(kind: &SettingKind, value: &toml::Value) -> Option<Value> {
    match (kind, value) {
        (SettingKind::Text { .. } | SettingKind::Select { .. }, toml::Value::String(text)) => {
            Some(Value::String(text.clone()))
        }
        (SettingKind::Number { .. }, toml::Value::Integer(number)) => Some(Value::from(*number)),
        (SettingKind::Checkbox { .. }, toml::Value::Boolean(flag)) => Some(Value::Bool(*flag)),
        _ => None,
    }
}

fn field(spec: &SettingSpec, value: Option<&Value>) -> FormField {
    let text = |value: Option<&Value>| match value {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Number(number)) => number.to_string(),
        _ => String::new(),
    };
    let kind = match &spec.kind {
        SettingKind::Text { placeholder, .. } => FieldKind::Text {
            value: text(value),
            placeholder: placeholder.clone(),
        },
        SettingKind::Number { min, max, .. } => FieldKind::Text {
            value: text(value),
            placeholder: match (min, max) {
                (Some(min), Some(max)) => format!("{min}–{max}"),
                _ => String::new(),
            },
        },
        SettingKind::Secret { placeholder } => FieldKind::Password {
            placeholder: if value.is_some() {
                SAVED_SECRET.to_owned()
            } else {
                placeholder.clone()
            },
        },
        SettingKind::Checkbox { .. } => FieldKind::Checkbox {
            value: matches!(value, Some(Value::Bool(true))),
        },
        SettingKind::Select { options, .. } => FieldKind::Select {
            options: options
                .iter()
                .map(|option| SelectOption {
                    value: option.value.clone(),
                    title: option.title.clone(),
                })
                .collect(),
            value: text(value),
        },
    };
    FormField {
        id: spec.id.clone(),
        label: spec.title.clone(),
        kind,
        required: spec.required && !matches!(spec.kind, SettingKind::Secret { .. }),
        info: (!spec.description.is_empty()).then(|| spec.description.clone()),
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use askoala_core::view::{FieldKind, FieldValue, FormValues};
    use askoala_protocol::manifest::Manifest;
    use serde_json::Value;

    use super::{FileSecrets, MemorySecrets, PluginSettings, SecretStore, UnavailableSecrets};

    fn manifest() -> Manifest {
        Manifest::parse(
            "manifest_version = 1\nid = \"llm\"\nname = \"LLM\"\nversion = \"1\"\nprotocol = 1\n\
             entrypoint = \"bin/llm\"\n[[commands]]\nid = \"main\"\nname = \"Main\"\n\
             [[settings]]\nid = \"url\"\ntitle = \"Gateway\"\ntype = \"text\"\ndefault = \"https://x\"\nrequired = true\n\
             [[settings]]\nid = \"key\"\ntitle = \"API Key\"\ntype = \"secret\"\nrequired = true\n\
             [[settings]]\nid = \"tokens\"\ntitle = \"Tokens\"\ntype = \"number\"\nmin = 1\nmax = 10\n\
             [[settings]]\nid = \"stream\"\ntitle = \"Stream\"\ntype = \"checkbox\"\ndefault = true\n",
        )
        .unwrap()
    }

    fn form(pairs: &[(&str, FieldValue)]) -> FormValues {
        pairs
            .iter()
            .map(|(key, value)| ((*key).to_owned(), value.clone()))
            .collect()
    }

    fn text(value: &str) -> FieldValue {
        FieldValue::Text(value.to_owned())
    }

    #[test]
    fn defaults_validation_secrets_and_removal() {
        let dir = tempfile::tempdir().unwrap();
        let settings = PluginSettings::new(dir.path(), "llm");
        let secrets = MemorySecrets::default();
        let manifest = manifest();
        let values = settings.values(&manifest, &secrets);
        assert_eq!(values["url"], "https://x");
        assert_eq!(values["stream"], true);
        assert!(!values.contains_key("key"), "no secret yet");
        assert_eq!(settings.missing(&manifest, &secrets), ["API Key"]);

        let errors = settings
            .submit(
                &manifest,
                &form(&[("url", text("")), ("tokens", text("99"))]),
                &secrets,
            )
            .unwrap_err();
        assert!(
            errors.contains_key("url")
                && errors.contains_key("key")
                && errors.contains_key("tokens")
        );

        let valid = form(&[
            ("url", text("https://gw")),
            ("key", text("sk-123")),
            ("tokens", text("5")),
            ("stream", FieldValue::Bool(false)),
        ]);
        settings.submit(&manifest, &valid, &secrets).unwrap();
        let values = settings.values(&manifest, &secrets);
        assert_eq!(values["key"], "sk-123");
        assert_eq!(values["tokens"], 5);
        assert_eq!(values["stream"], false);
        assert!(settings.missing(&manifest, &secrets).is_empty());
        let file = std::fs::read_to_string(settings.file()).unwrap();
        assert!(
            !file.contains("sk-123"),
            "secrets never land in the settings file"
        );

        // The form never carries the secret; empty keeps it.
        let shown = settings.form(&manifest, &secrets);
        let key = shown.fields.iter().find(|field| field.id == "key").unwrap();
        assert!(
            matches!(&key.kind, FieldKind::Password { placeholder } if placeholder.starts_with("Saved"))
        );
        settings
            .submit(
                &manifest,
                &form(&[("url", text("https://gw")), ("key", text(""))]),
                &secrets,
            )
            .unwrap();
        assert_eq!(settings.values(&manifest, &secrets)["key"], "sk-123");

        settings.remove(&secrets).unwrap();
        assert!(!settings.file().exists());
        assert_eq!(secrets.get("llm", "key").unwrap(), None);
        assert_eq!(settings.values(&manifest, &secrets)["url"], "https://x");
    }

    #[test]
    fn hand_edits_of_the_wrong_type_fall_back_to_defaults() {
        let dir = tempfile::tempdir().unwrap();
        let settings = PluginSettings::new(dir.path(), "llm");
        std::fs::create_dir_all(dir.path().join("plugins")).unwrap();
        std::fs::write(settings.file(), "url = 3\nstream = false\n").unwrap();
        let values = settings.values(&manifest(), &MemorySecrets::default());
        assert_eq!(values["url"], Value::String("https://x".to_owned()));
        assert_eq!(values["stream"], false);
    }

    #[test]
    fn file_and_unavailable_stores() {
        let dir = tempfile::tempdir().unwrap();
        let store = FileSecrets::new(dir.path().join("secrets"));
        store.set("llm", "key", Some("sk")).unwrap();
        assert_eq!(store.get("llm", "key").unwrap().as_deref(), Some("sk"));
        let mode = std::fs::metadata(dir.path().join("secrets/llm.toml"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600);
        store.delete_plugin("llm").unwrap();
        assert_eq!(store.get("llm", "key").unwrap(), None);

        let none = UnavailableSecrets("no keyring".to_owned());
        assert!(
            none.set("llm", "key", Some("x"))
                .unwrap_err()
                .contains("no keyring")
        );
        assert!(none.set("llm", "key", None).is_ok());
    }
}
