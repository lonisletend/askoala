//! Secret plugin settings in the system keyring through the freedesktop
//! Secret Service API (GNOME Keyring, `KeePassXC`, `KWallet`).
//!
//! Each secret is one item in the default collection with the attributes
//! `application = askoala`, `askoala-plugin = <id>` and
//! `askoala-setting = <key>`, so it shows up (and can be deleted) in
//! GNOME's Passwords and Keys. Secrets travel in the "plain" session
//! algorithm over the session bus, like libsecret's default.

use std::{collections::HashMap, fmt};

use askoala_plugin_runtime::SecretStore;
use zbus::{
    blocking::{Connection, Proxy},
    zvariant::{ObjectPath, OwnedObjectPath, OwnedValue, Value},
};

const BUS: &str = "org.freedesktop.secrets";
const SERVICE_PATH: &str = "/org/freedesktop/secrets";
const SERVICE: &str = "org.freedesktop.Secret.Service";
const COLLECTION: &str = "org.freedesktop.Secret.Collection";
const ITEM: &str = "org.freedesktop.Secret.Item";
const DEFAULT_COLLECTION: &str = "/org/freedesktop/secrets/aliases/default";
/// "No prompt needed" in Secret Service replies.
const NO_PROMPT: &str = "/";

/// `(session, parameters, value, content type)`.
type Secret = (OwnedObjectPath, Vec<u8>, Vec<u8>, String);

pub struct Keyring {
    connection: Connection,
    session: OwnedObjectPath,
}

impl fmt::Debug for Keyring {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Keyring")
    }
}

impl Keyring {
    /// Opens a session; fails when no Secret Service is running or the
    /// default collection is locked.
    ///
    /// # Errors
    ///
    /// Returns a message for diagnostics.
    pub fn connect() -> Result<Self, String> {
        let connection = Connection::session().map_err(|error| error.to_string())?;
        let service = Proxy::new(&connection, BUS, SERVICE_PATH, SERVICE)
            .map_err(|error| error.to_string())?;
        let (_, session): (OwnedValue, OwnedObjectPath) = service
            .call("OpenSession", &("plain", Value::from("")))
            .map_err(|error| format!("no Secret Service: {error}"))?;
        let keyring = Self {
            connection,
            session,
        };
        let locked: bool = keyring
            .proxy(DEFAULT_COLLECTION, COLLECTION)?
            .get_property("Locked")
            .map_err(|error| format!("no default keyring: {error}"))?;
        if locked {
            return Err("the default keyring is locked".to_owned());
        }
        Ok(keyring)
    }

    fn proxy<'a>(&'a self, path: &'a str, interface: &'a str) -> Result<Proxy<'a>, String> {
        Proxy::new(&self.connection, BUS, path, interface).map_err(|error| error.to_string())
    }

    fn items(&self, attributes: &HashMap<&str, &str>) -> Result<Vec<OwnedObjectPath>, String> {
        let service = self.proxy(SERVICE_PATH, SERVICE)?;
        let (unlocked, _locked): (Vec<OwnedObjectPath>, Vec<OwnedObjectPath>) = service
            .call("SearchItems", &(attributes,))
            .map_err(|error| error.to_string())?;
        Ok(unlocked)
    }
}

fn attributes<'a>(plugin: &'a str, key: Option<&'a str>) -> HashMap<&'a str, &'a str> {
    let mut map = HashMap::from([("application", "askoala"), ("askoala-plugin", plugin)]);
    if let Some(key) = key {
        map.insert("askoala-setting", key);
    }
    map
}

impl SecretStore for Keyring {
    fn describe(&self) -> String {
        "the system keyring".to_owned()
    }

    fn get(&self, plugin: &str, key: &str) -> Result<Option<String>, String> {
        let Some(item) = self
            .items(&attributes(plugin, Some(key)))?
            .into_iter()
            .next()
        else {
            return Ok(None);
        };
        let proxy = self.proxy(item.as_str(), ITEM)?;
        let (_, _, value, _): Secret = proxy
            .call("GetSecret", &(&self.session,))
            .map_err(|error| error.to_string())?;
        String::from_utf8(value)
            .map(Some)
            .map_err(|_| "the stored secret is not text".to_owned())
    }

    fn set(&self, plugin: &str, key: &str, value: Option<&str>) -> Result<(), String> {
        let Some(value) = value else {
            for item in self.items(&attributes(plugin, Some(key)))? {
                self.proxy(item.as_str(), ITEM)?
                    .call::<_, _, OwnedObjectPath>("Delete", &())
                    .map_err(|error| error.to_string())?;
            }
            return Ok(());
        };
        let collection = self.proxy(DEFAULT_COLLECTION, COLLECTION)?;
        let label = format!("Askoala: {plugin} {key}");
        let mut properties: HashMap<&str, Value> = HashMap::new();
        properties.insert("org.freedesktop.Secret.Item.Label", Value::from(label));
        properties.insert(
            "org.freedesktop.Secret.Item.Attributes",
            Value::from(attributes(plugin, Some(key))),
        );
        let secret = (
            ObjectPath::from(&self.session),
            Vec::<u8>::new(),
            value.as_bytes().to_vec(),
            "text/plain",
        );
        let (_item, prompt): (OwnedObjectPath, OwnedObjectPath) = collection
            .call("CreateItem", &(properties, secret, true))
            .map_err(|error| error.to_string())?;
        if prompt.as_str() == NO_PROMPT {
            Ok(())
        } else {
            Err("the keyring asked for confirmation; unlock it and try again".to_owned())
        }
    }

    fn delete_plugin(&self, plugin: &str) -> Result<(), String> {
        for item in self.items(&attributes(plugin, None))? {
            self.proxy(item.as_str(), ITEM)?
                .call::<_, _, OwnedObjectPath>("Delete", &())
                .map_err(|error| error.to_string())?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use askoala_plugin_runtime::SecretStore;

    use super::Keyring;

    /// Writes and deletes one item in the session keyring:
    /// `cargo test -p askoala-platform-linux -- --ignored keyring`.
    #[test]
    #[ignore = "uses the session keyring"]
    fn keyring_round_trip() {
        let keyring = Keyring::connect().unwrap();
        let plugin = "askoala-test-plugin";
        keyring.set(plugin, "token", Some("first")).unwrap();
        keyring.set(plugin, "token", Some("second")).unwrap();
        assert_eq!(
            keyring.get(plugin, "token").unwrap().as_deref(),
            Some("second")
        );
        keyring.set(plugin, "other", Some("x")).unwrap();
        keyring.delete_plugin(plugin).unwrap();
        assert_eq!(keyring.get(plugin, "token").unwrap(), None);
        assert_eq!(keyring.get(plugin, "other").unwrap(), None);
    }
}
