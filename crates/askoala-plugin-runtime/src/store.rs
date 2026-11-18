//! Enabled flags and capability grants, kept in the shared state database
//! (`docs/design.md` section 10).

use std::{collections::HashMap, path::Path, sync::Mutex, time::Duration};

use rusqlite::{Connection, OptionalExtension, params};
use tracing::warn;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PluginRecord {
    pub enabled: bool,
    /// Capabilities the user allowed.
    pub granted: Vec<String>,
}

pub struct StateStore {
    connection: Mutex<Connection>,
}

impl StateStore {
    /// Opens the `plugin_state` table. Falls back to an in-memory table so
    /// plugins keep working when the database is unavailable.
    #[must_use]
    pub fn open(database: &Path) -> Self {
        match Self::try_open(database) {
            Ok(store) => store,
            Err(error) => {
                warn!(%error, "plugin state unavailable; keeping it in memory");
                Self::in_memory()
            }
        }
    }

    /// # Panics
    ///
    /// Panics when `SQLite` cannot create an in-memory database.
    #[must_use]
    pub fn in_memory() -> Self {
        let connection = Connection::open_in_memory().expect("in-memory SQLite");
        Self::create(&connection).expect("create plugin_state");
        Self {
            connection: Mutex::new(connection),
        }
    }

    fn try_open(database: &Path) -> rusqlite::Result<Self> {
        let connection = Connection::open(database)?;
        connection.busy_timeout(Duration::from_secs(2))?;
        Self::create(&connection)?;
        Ok(Self {
            connection: Mutex::new(connection),
        })
    }

    fn create(connection: &Connection) -> rusqlite::Result<()> {
        connection.execute_batch(
            "CREATE TABLE IF NOT EXISTS plugin_state (
                 id TEXT PRIMARY KEY,
                 enabled INTEGER NOT NULL,
                 granted TEXT NOT NULL,
                 updated_at INTEGER NOT NULL DEFAULT (unixepoch())
             );",
        )
    }

    fn connection(&self) -> std::sync::MutexGuard<'_, Connection> {
        self.connection
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// # Errors
    ///
    /// Returns the `SQLite` error.
    pub fn get(&self, id: &str) -> rusqlite::Result<Option<PluginRecord>> {
        self.connection()
            .query_row(
                "SELECT enabled, granted FROM plugin_state WHERE id = ?1",
                [id],
                |row| Ok(record(row.get(0)?, &row.get::<_, String>(1)?)),
            )
            .optional()
    }

    /// # Errors
    ///
    /// Returns the `SQLite` error.
    pub fn all(&self) -> rusqlite::Result<HashMap<String, PluginRecord>> {
        let connection = self.connection();
        let mut statement = connection.prepare("SELECT id, enabled, granted FROM plugin_state")?;
        let rows = statement.query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                record(row.get(1)?, &row.get::<_, String>(2)?),
            ))
        })?;
        rows.collect()
    }

    /// # Errors
    ///
    /// Returns the `SQLite` error.
    pub fn put(&self, id: &str, record: &PluginRecord) -> rusqlite::Result<()> {
        let granted = serde_json::to_string(&record.granted).unwrap_or_else(|_| "[]".to_owned());
        self.connection().execute(
            "INSERT INTO plugin_state(id, enabled, granted) VALUES (?1, ?2, ?3)
             ON CONFLICT(id) DO UPDATE SET enabled = ?2, granted = ?3,
                 updated_at = unixepoch()",
            params![id, record.enabled, granted],
        )?;
        Ok(())
    }

    /// # Errors
    ///
    /// Returns the `SQLite` error.
    pub fn remove(&self, id: &str) -> rusqlite::Result<()> {
        self.connection()
            .execute("DELETE FROM plugin_state WHERE id = ?1", [id])?;
        Ok(())
    }
}

fn record(enabled: bool, granted: &str) -> PluginRecord {
    PluginRecord {
        enabled,
        granted: serde_json::from_str(granted).unwrap_or_default(),
    }
}

#[cfg(test)]
mod tests {
    use super::{PluginRecord, StateStore};

    #[test]
    fn round_trips_records_across_reopen() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.sqlite");
        let store = StateStore::open(&path);
        assert_eq!(store.get("hello").unwrap(), None);
        let record = PluginRecord {
            enabled: false,
            granted: vec!["storage".to_owned()],
        };
        store.put("hello", &record).unwrap();
        store
            .put(
                "other",
                &PluginRecord {
                    enabled: true,
                    granted: Vec::new(),
                },
            )
            .unwrap();
        drop(store);

        let store = StateStore::open(&path);
        assert_eq!(store.get("hello").unwrap(), Some(record));
        store.remove("hello").unwrap();
        assert_eq!(store.all().unwrap().len(), 1);
    }
}
