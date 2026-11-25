//! Text history in its own private `SQLite` file (`docs/design.md` 8.2).

use std::{
    os::unix::fs::PermissionsExt,
    path::Path,
    sync::{Mutex, MutexGuard},
    time::Duration,
};

use rusqlite::{Connection, OptionalExtension, params};

/// Limits applied on every insert.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Limits {
    pub max_items: usize,
    pub retention_secs: i64,
    pub max_item_bytes: usize,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Clip {
    pub id: i64,
    pub text: String,
    pub source_app: String,
    pub first_copied: i64,
    pub last_copied: i64,
    pub copies: i64,
}

pub struct History {
    connection: Mutex<Connection>,
    limits: Mutex<Limits>,
}

/// FNV-1a: a stable, dependency-free key for deduplication. Equal hashes
/// are confirmed by comparing the text.
fn fingerprint(text: &str) -> i64 {
    let hash = text.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
    });
    i64::from_ne_bytes(hash.to_ne_bytes())
}

impl History {
    /// Opens or creates the history; the file is readable by the user only.
    ///
    /// # Errors
    ///
    /// Returns the `SQLite` or I/O error.
    pub fn open(path: &Path, limits: Limits) -> rusqlite::Result<Self> {
        let connection = askoala_core::sqlite::open(path, |connection| {
            // Files from older runs or other tools may be wider.
            let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
            Self::create(connection)
        })?;
        Self::with_connection(connection, limits)
    }

    /// # Errors
    ///
    /// Returns the `SQLite` error.
    pub fn in_memory(limits: Limits) -> rusqlite::Result<Self> {
        Self::with_connection(Connection::open_in_memory()?, limits)
    }

    fn with_connection(connection: Connection, limits: Limits) -> rusqlite::Result<Self> {
        connection.busy_timeout(Duration::from_secs(2))?;
        Self::create(&connection)?;
        Ok(Self {
            connection: Mutex::new(connection),
            limits: Mutex::new(limits),
        })
    }

    fn create(connection: &Connection) -> rusqlite::Result<()> {
        connection.pragma_update(None, "journal_mode", "WAL")?;
        connection.execute_batch(
            "CREATE TABLE IF NOT EXISTS clips (
                 id INTEGER PRIMARY KEY,
                 hash INTEGER NOT NULL,
                 text TEXT NOT NULL,
                 source_app TEXT NOT NULL,
                 first_copied INTEGER NOT NULL,
                 last_copied INTEGER NOT NULL,
                 copies INTEGER NOT NULL
             );
             CREATE INDEX IF NOT EXISTS clips_hash ON clips(hash);
             CREATE INDEX IF NOT EXISTS clips_last ON clips(last_copied);
             CREATE TABLE IF NOT EXISTS clip_settings (
                 key TEXT PRIMARY KEY,
                 value TEXT NOT NULL
             );",
        )
    }

    fn connection(&self) -> MutexGuard<'_, Connection> {
        self.connection
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    #[must_use]
    pub fn limits(&self) -> Limits {
        *self
            .limits
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// New limits apply from the next copy or prune.
    pub fn set_limits(&self, limits: Limits) {
        *self
            .limits
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = limits;
    }

    /// Adds `text`, or moves an identical entry to the top. Returns false
    /// when the text is empty or too large.
    ///
    /// # Errors
    ///
    /// Returns the `SQLite` error.
    pub fn record(&self, text: &str, source_app: &str, now: i64) -> rusqlite::Result<bool> {
        if text.trim().is_empty() || text.len() > self.limits().max_item_bytes {
            return Ok(false);
        }
        let hash = fingerprint(text);
        let mut connection = self.connection();
        let transaction = connection.transaction()?;
        let existing: Option<i64> = transaction
            .query_row(
                "SELECT id FROM clips WHERE hash = ?1 AND text = ?2",
                params![hash, text],
                |row| row.get(0),
            )
            .optional()?;
        match existing {
            Some(id) => {
                transaction.execute(
                    "UPDATE clips SET last_copied = ?2, copies = copies + 1,
                         source_app = CASE WHEN ?3 = '' THEN source_app ELSE ?3 END
                     WHERE id = ?1",
                    params![id, now, source_app],
                )?;
            }
            None => {
                transaction.execute(
                    "INSERT INTO clips(hash, text, source_app, first_copied, last_copied, copies)
                     VALUES (?1, ?2, ?3, ?4, ?4, 1)",
                    params![hash, text, source_app, now],
                )?;
            }
        }
        Self::prune_in(&transaction, self.limits(), now)?;
        transaction.commit()?;
        Ok(true)
    }

    fn prune_in(connection: &Connection, limits: Limits, now: i64) -> rusqlite::Result<()> {
        connection.execute(
            "DELETE FROM clips WHERE last_copied < ?1",
            [now - limits.retention_secs],
        )?;
        connection.execute(
            "DELETE FROM clips WHERE id NOT IN
                 (SELECT id FROM clips ORDER BY last_copied DESC, id DESC LIMIT ?1)",
            [i64::try_from(limits.max_items).unwrap_or(i64::MAX)],
        )?;
        Ok(())
    }

    /// Applies retention, e.g. at startup.
    ///
    /// # Errors
    ///
    /// Returns the `SQLite` error.
    pub fn prune(&self, now: i64) -> rusqlite::Result<()> {
        Self::prune_in(&self.connection(), self.limits(), now)
    }

    /// Newest first.
    ///
    /// # Errors
    ///
    /// Returns the `SQLite` error.
    pub fn all(&self) -> rusqlite::Result<Vec<Clip>> {
        let connection = self.connection();
        let mut statement = connection.prepare(
            "SELECT id, text, source_app, first_copied, last_copied, copies
             FROM clips ORDER BY last_copied DESC, id DESC",
        )?;
        let rows = statement.query_map([], |row| {
            Ok(Clip {
                id: row.get(0)?,
                text: row.get(1)?,
                source_app: row.get(2)?,
                first_copied: row.get(3)?,
                last_copied: row.get(4)?,
                copies: row.get(5)?,
            })
        })?;
        rows.collect()
    }

    /// # Errors
    ///
    /// Returns the `SQLite` error.
    pub fn get(&self, id: i64) -> rusqlite::Result<Option<String>> {
        self.connection()
            .query_row("SELECT text FROM clips WHERE id = ?1", [id], |row| {
                row.get(0)
            })
            .optional()
    }

    /// # Errors
    ///
    /// Returns the `SQLite` error.
    pub fn delete(&self, id: i64) -> rusqlite::Result<()> {
        self.connection()
            .execute("DELETE FROM clips WHERE id = ?1", [id])?;
        Ok(())
    }

    /// Deletes every entry and compacts the file so the text is gone from
    /// disk, not only unlinked.
    ///
    /// # Errors
    ///
    /// Returns the `SQLite` error.
    pub fn clear(&self) -> rusqlite::Result<()> {
        let connection = self.connection();
        connection.execute("DELETE FROM clips", [])?;
        connection.execute_batch("PRAGMA wal_checkpoint(TRUNCATE); VACUUM;")?;
        Ok(())
    }

    #[must_use]
    pub fn paused(&self) -> bool {
        self.connection()
            .query_row(
                "SELECT value FROM clip_settings WHERE key = 'paused'",
                [],
                |row| row.get::<_, String>(0),
            )
            .is_ok_and(|value| value == "1")
    }

    /// # Errors
    ///
    /// Returns the `SQLite` error.
    pub fn set_paused(&self, paused: bool) -> rusqlite::Result<()> {
        self.connection().execute(
            "INSERT INTO clip_settings(key, value) VALUES ('paused', ?1)
             ON CONFLICT(key) DO UPDATE SET value = ?1",
            [if paused { "1" } else { "0" }],
        )?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use super::{History, Limits};

    fn limits() -> Limits {
        Limits {
            max_items: 3,
            retention_secs: 100,
            max_item_bytes: 16,
        }
    }

    fn texts(history: &History) -> Vec<String> {
        history
            .all()
            .unwrap()
            .into_iter()
            .map(|clip| clip.text)
            .collect()
    }

    #[test]
    fn deduplicates_orders_and_applies_limits() {
        let history = History::in_memory(limits()).unwrap();
        assert!(history.record("one", "a", 1).unwrap());
        assert!(history.record("two", "b", 2).unwrap());
        assert!(history.record("one", "", 3).unwrap());
        assert_eq!(texts(&history), ["one", "two"]);
        let one = &history.all().unwrap()[0];
        assert_eq!(
            (one.copies, one.first_copied, one.source_app.as_str()),
            (2, 1, "a")
        );

        assert!(!history.record("   ", "a", 4).unwrap(), "blank is skipped");
        assert!(
            !history.record(&"x".repeat(17), "a", 4).unwrap(),
            "too large"
        );

        history.record("three", "c", 5).unwrap();
        history.record("four", "c", 6).unwrap();
        assert_eq!(texts(&history), ["four", "three", "one"], "max_items");

        history.prune(104).unwrap();
        assert_eq!(texts(&history), ["four", "three"], "retention");
    }

    #[test]
    fn file_is_private_and_pause_and_clear_persist() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("clipboard.sqlite");
        let history = History::open(&path, limits()).unwrap();
        let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
        history.record("secret-ish", "a", 1).unwrap();
        history.set_paused(true).unwrap();
        drop(history);

        let history = History::open(&path, limits()).unwrap();
        assert!(history.paused());
        assert_eq!(texts(&history), ["secret-ish"]);
        history.clear().unwrap();
        assert!(texts(&history).is_empty());
        let id = history.all().unwrap().first().map(|clip| clip.id);
        assert_eq!(id, None);
    }
}
