//! `storage` capability: a plugin-private JSON key-value file.

use std::{
    fs::{self, DirBuilder, OpenOptions},
    io::Write,
    os::unix::fs::{DirBuilderExt, OpenOptionsExt},
    path::{Path, PathBuf},
    sync::Mutex,
};

use askoala_protocol::message::{RpcError, error_code};
use serde_json::{Map, Value};

pub const STORAGE_QUOTA_BYTES: usize = 1024 * 1024;
const MAX_KEY_BYTES: usize = 256;

pub struct PluginStorage {
    path: PathBuf,
    /// Serializes read-modify-write cycles of concurrent host calls.
    lock: Mutex<()>,
}

impl PluginStorage {
    /// Storage for plugin `id` under `data_dir/plugin-data/<id>/storage.json`.
    #[must_use]
    pub fn new(data_dir: &Path, id: &str) -> Self {
        Self {
            path: data_dir.join("plugin-data").join(id).join("storage.json"),
            lock: Mutex::new(()),
        }
    }

    /// Handles `get`, `set` and `delete`.
    ///
    /// # Errors
    ///
    /// Returns JSON-RPC errors for unknown methods, bad parameters, quota
    /// overruns and I/O failures.
    pub fn call(&self, method: &str, params: &Value) -> Result<Value, RpcError> {
        let key = params
            .get("key")
            .and_then(Value::as_str)
            .filter(|key| !key.is_empty() && key.len() <= MAX_KEY_BYTES)
            .ok_or_else(|| {
                RpcError::new(
                    error_code::INVALID_PARAMS,
                    format!("key must be a string of 1–{MAX_KEY_BYTES} bytes"),
                )
            })?;
        let _guard = self
            .lock
            .lock()
            .map_err(|_| internal("storage lock poisoned"))?;
        let mut map = self.load()?;
        match method {
            "get" => Ok(map.get(key).cloned().unwrap_or(Value::Null)),
            "set" => {
                let value = params.get("value").cloned().unwrap_or(Value::Null);
                map.insert(key.to_owned(), value);
                self.save(&map)?;
                Ok(Value::Null)
            }
            "delete" => {
                if map.remove(key).is_some() {
                    self.save(&map)?;
                }
                Ok(Value::Null)
            }
            other => Err(RpcError::new(
                error_code::METHOD_NOT_FOUND,
                format!("storage has no method {other}"),
            )),
        }
    }

    fn load(&self) -> Result<Map<String, Value>, RpcError> {
        match fs::read(&self.path) {
            Ok(bytes) => serde_json::from_slice(&bytes)
                .map_err(|error| internal(format!("corrupt plugin storage: {error}"))),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Map::new()),
            Err(error) => Err(internal(error.to_string())),
        }
    }

    /// Writes to a temporary file and renames it, so a crash never leaves a
    /// half-written store.
    fn save(&self, map: &Map<String, Value>) -> Result<(), RpcError> {
        let bytes = serde_json::to_vec(map).map_err(|error| internal(error.to_string()))?;
        if bytes.len() > STORAGE_QUOTA_BYTES {
            return Err(RpcError::new(
                error_code::LIMIT_EXCEEDED,
                format!("plugin storage would exceed {STORAGE_QUOTA_BYTES} bytes"),
            ));
        }
        let dir = self
            .path
            .parent()
            .ok_or_else(|| internal("storage path has no parent"))?;
        DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir)
            .map_err(|error| internal(error.to_string()))?;
        let temp = self.path.with_extension("json.tmp");
        let mut file = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&temp)
            .map_err(|error| internal(error.to_string()))?;
        file.write_all(&bytes)
            .and_then(|()| file.sync_all())
            .and_then(|()| fs::rename(&temp, &self.path))
            .map_err(|error| internal(error.to_string()))
    }
}

fn internal(message: impl Into<String>) -> RpcError {
    RpcError::new(error_code::INTERNAL_ERROR, message)
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use askoala_protocol::message::error_code;
    use serde_json::json;

    use super::{PluginStorage, STORAGE_QUOTA_BYTES};

    #[test]
    fn set_get_delete_round_trip_with_private_file() {
        let dir = tempfile::tempdir().unwrap();
        let storage = PluginStorage::new(dir.path(), "hello");
        assert_eq!(
            storage.call("get", &json!({"key": "n"})).unwrap(),
            json!(null)
        );
        storage
            .call("set", &json!({"key": "n", "value": 3}))
            .unwrap();
        assert_eq!(storage.call("get", &json!({"key": "n"})).unwrap(), json!(3));
        storage.call("delete", &json!({"key": "n"})).unwrap();
        assert_eq!(
            storage.call("get", &json!({"key": "n"})).unwrap(),
            json!(null)
        );

        let file = dir.path().join("plugin-data/hello/storage.json");
        assert_eq!(
            std::fs::metadata(&file).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }

    #[test]
    fn rejects_bad_keys_unknown_methods_and_quota_overruns() {
        let dir = tempfile::tempdir().unwrap();
        let storage = PluginStorage::new(dir.path(), "hello");
        assert_eq!(
            storage.call("get", &json!({})).unwrap_err().code,
            error_code::INVALID_PARAMS
        );
        assert_eq!(
            storage.call("drop", &json!({"key": "a"})).unwrap_err().code,
            error_code::METHOD_NOT_FOUND
        );
        let big = "x".repeat(STORAGE_QUOTA_BYTES);
        assert_eq!(
            storage
                .call("set", &json!({"key": "a", "value": big}))
                .unwrap_err()
                .code,
            error_code::LIMIT_EXCEEDED
        );
    }
}
