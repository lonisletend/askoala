use std::{fs::OpenOptions, path::Path};

use rusqlite::{Connection, OpenFlags};
use thiserror::Error;

use crate::AppPaths;

pub const SCHEMA_VERSION: u32 = 1;

pub struct Database {
    connection: Connection,
}

#[derive(Debug, Error)]
pub enum DatabaseError {
    #[error("failed to create database file {path}: {source}")]
    Create {
        path: String,
        source: std::io::Error,
    },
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
        create_private_file(&path)?;
        let connection = Connection::open_with_flags(
            path,
            OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_CREATE,
        )?;
        let mut database = Self { connection };
        database.migrate()?;
        Ok(database)
    }

    #[must_use]
    pub fn schema_version(&self) -> u32 {
        self.connection
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .unwrap_or(0)
    }

    fn migrate(&mut self) -> Result<(), DatabaseError> {
        self.connection.pragma_update(None, "journal_mode", "WAL")?;
        self.connection.pragma_update(None, "foreign_keys", true)?;

        let current = self.schema_version();
        if current < 1 {
            let transaction = self.connection.transaction()?;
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
}

fn create_private_file(path: &Path) -> Result<(), DatabaseError> {
    let mut options = OpenOptions::new();
    options.create(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options
        .open(path)
        .map(|_| ())
        .map_err(|source| DatabaseError::Create {
            path: path.display().to_string(),
            source,
        })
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
}
