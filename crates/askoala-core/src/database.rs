use std::path::Path;

use rusqlite::Connection;
use thiserror::Error;

use crate::AppPaths;

pub const SCHEMA_VERSION: u32 = 1;

pub struct Database {
    connection: Connection,
}

#[derive(Debug, Error)]
pub enum DatabaseError {
    #[error("database operation failed: {0}")]
    Sql(#[from] rusqlite::Error),
}

impl Database {
    /// Opens the application database and applies all pending migrations.
    ///
    /// # Errors
    ///
    /// Returns an error when the database file cannot be created or `SQLite` fails.
    pub fn open(paths: &AppPaths) -> Result<Self, DatabaseError> {
        let path = paths.database_file();
        let connection = crate::sqlite::open(&path, |connection| migrate(connection, &path))?;
        Ok(Self { connection })
    }

    #[must_use]
    pub fn schema_version(&self) -> u32 {
        schema_version(&self.connection)
    }
}

fn schema_version(connection: &Connection) -> u32 {
    connection
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .unwrap_or(0)
}

/// Applies pending migrations, each in a transaction. An existing database
/// is first copied to `<name>.bak-v<version>` so a failed or unwanted
/// upgrade can be undone by hand.
fn migrate(connection: &mut Connection, path: &Path) -> rusqlite::Result<()> {
    connection.pragma_update(None, "journal_mode", "WAL")?;
    connection.pragma_update(None, "foreign_keys", true)?;

    let current = schema_version(connection);
    if current > 0 && current < SCHEMA_VERSION {
        let backup = format!("{}.bak-v{current}", path.display());
        let _ = std::fs::remove_file(&backup);
        connection.execute("VACUUM INTO ?1", [&backup])?;
    }
    if current < 1 {
        let transaction = connection.transaction()?;
        transaction.execute_batch(
            "CREATE TABLE schema_migrations (\n\
                version INTEGER PRIMARY KEY,\n\
                applied_at INTEGER NOT NULL DEFAULT (unixepoch())\n\
             );\n\
             INSERT INTO schema_migrations(version) VALUES (1);\n\
             PRAGMA user_version = 1;",
        )?;
        transaction.commit()?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use tempfile::TempDir;

    use super::*;

    #[test]
    fn creates_schema_and_reopens_idempotently() {
        let root = TempDir::new().unwrap();
        let paths = AppPaths::for_test(root.path()).unwrap();

        let first = Database::open(&paths).unwrap();
        assert_eq!(first.schema_version(), SCHEMA_VERSION);
        drop(first);

        let second = Database::open(&paths).unwrap();
        assert_eq!(second.schema_version(), SCHEMA_VERSION);
    }

    #[test]
    fn corrupt_state_database_is_replaced_and_kept_aside() {
        let root = TempDir::new().unwrap();
        let paths = AppPaths::for_test(root.path()).unwrap();
        std::fs::write(
            paths.database_file(),
            b"definitely not sqlite, just junk bytes",
        )
        .unwrap();
        let database = Database::open(&paths).unwrap();
        assert_eq!(database.schema_version(), SCHEMA_VERSION);
        let kept = std::fs::read_dir(&paths.state_dir)
            .unwrap()
            .filter_map(Result::ok)
            .any(|entry| entry.file_name().to_string_lossy().contains(".corrupt-"));
        assert!(kept);
    }
}
