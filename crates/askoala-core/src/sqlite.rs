//! Opening the `SQLite` files Askoala keeps (`docs/design.md` section 11).
//!
//! A damaged file must not take the launcher down. A file `SQLite` reports
//! as not a database or corrupt is renamed to `<name>.corrupt-<time>` (with
//! its `-wal`/`-shm`) and replaced by an empty one; permission and other I/O
//! errors are returned unchanged, since moving the file would not help.

use std::{
    fs::OpenOptions,
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use rusqlite::{Connection, ErrorCode};
use tracing::{error, warn};

/// Opens `path` (created with mode 0600), checks it is readable and runs
/// `init` (schema creation, migrations). A corrupt file is quarantined and
/// the open retried once.
///
/// # Errors
///
/// Returns the `SQLite` error when the file cannot be opened even after
/// quarantine, e.g. because the directory is not writable.
pub fn open(
    path: &Path,
    init: impl Fn(&mut Connection) -> rusqlite::Result<()>,
) -> rusqlite::Result<Connection> {
    match try_open(path, &init) {
        Err(error) if is_corruption(&error) => {
            let moved = quarantine(path);
            error!(
                path = %path.display(),
                moved_to = %moved.as_ref().map_or_else(|| "(not moved)".to_owned(), |path| path.display().to_string()),
                %error,
                "database is damaged; starting a new one"
            );
            try_open(path, &init)
        }
        result => result,
    }
}

fn try_open(
    path: &Path,
    init: &impl Fn(&mut Connection) -> rusqlite::Result<()>,
) -> rusqlite::Result<Connection> {
    OpenOptions::new()
        .create(true)
        .append(true)
        .mode(0o600)
        .open(path)
        .map_err(|error| rusqlite::Error::ToSqlConversionFailure(Box::new(error)))?;
    let mut connection = Connection::open(path)?;
    connection.busy_timeout(Duration::from_secs(2))?;
    // Reading the schema fails fast on a file that is not a database.
    connection.query_row("PRAGMA schema_version", [], |row| row.get::<_, i64>(0))?;
    let check: String = connection.query_row("PRAGMA quick_check(1)", [], |row| row.get(0))?;
    if check != "ok" {
        return Err(rusqlite::Error::SqliteFailure(
            rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_CORRUPT),
            Some(check),
        ));
    }
    init(&mut connection)?;
    Ok(connection)
}

/// `SQLite` reports damage as `NOTADB` or `CORRUPT`.
#[must_use]
pub fn is_corruption(error: &rusqlite::Error) -> bool {
    matches!(
        error.sqlite_error_code(),
        Some(ErrorCode::NotADatabase | ErrorCode::DatabaseCorrupt)
    )
}

/// Whether the disk or a size limit is full.
#[must_use]
pub fn is_full(error: &rusqlite::Error) -> bool {
    error.sqlite_error_code() == Some(ErrorCode::DiskFull)
}

fn quarantine(path: &Path) -> Option<PathBuf> {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs());
    let target = PathBuf::from(format!("{}.corrupt-{stamp}", path.display()));
    if let Err(error) = std::fs::rename(path, &target) {
        warn!(path = %path.display(), %error, "cannot move the damaged database aside");
        let _ = std::fs::remove_file(path);
        return None;
    }
    for suffix in ["-wal", "-shm"] {
        let companion = PathBuf::from(format!("{}{suffix}", path.display()));
        if companion.exists() {
            let _ = std::fs::rename(
                &companion,
                PathBuf::from(format!("{}{suffix}", target.display())),
            );
        }
    }
    Some(target)
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use super::{is_full, open};

    fn init(connection: &mut rusqlite::Connection) -> rusqlite::Result<()> {
        connection.execute_batch("CREATE TABLE IF NOT EXISTS t (v TEXT);")
    }

    #[test]
    fn garbage_is_quarantined_and_replaced() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.sqlite");
        std::fs::write(&path, vec![0x5a_u8; 8192]).unwrap();
        let connection = open(&path, init).unwrap();
        connection
            .execute("INSERT INTO t VALUES ('x')", [])
            .unwrap();
        let moved: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .filter_map(Result::ok)
            .filter(|entry| entry.file_name().to_string_lossy().contains(".corrupt-"))
            .collect();
        assert_eq!(moved.len(), 1, "the damaged file is kept for inspection");
        let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }

    #[test]
    fn unwritable_directory_is_an_error_not_a_quarantine() {
        let dir = tempfile::tempdir().unwrap();
        // A regular file as the parent path fails to open even under root
        // (e.g. inside CI containers where chmod 0o500 is bypassed by CAP_DAC_OVERRIDE).
        let not_a_dir = dir.path().join("not-a-dir");
        std::fs::write(&not_a_dir, b"keep").unwrap();
        let result = open(&not_a_dir.join("state.sqlite"), init);
        assert!(result.is_err());
        assert_eq!(std::fs::read(&not_a_dir).unwrap(), b"keep");

        // On non-root runs, also verify a read-only directory returns an error.
        let locked = dir.path().join("locked");
        std::fs::create_dir(&locked).unwrap();
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o500)).unwrap();
        let probe = locked.join(".probe");
        let enforced = std::fs::File::create(&probe).is_err();
        let _ = std::fs::remove_file(&probe);
        if enforced {
            let result = open(&locked.join("state.sqlite"), init);
            assert!(result.is_err());
        }
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o700)).unwrap();
    }

    #[test]
    fn full_disk_is_reported_as_full() {
        let dir = tempfile::tempdir().unwrap();
        let connection = open(&dir.path().join("small.sqlite"), init).unwrap();
        connection.pragma_update(None, "max_page_count", 3).unwrap();
        let big = "x".repeat(64 * 1024);
        let error = connection
            .execute("INSERT INTO t VALUES (?1)", [&big])
            .unwrap_err();
        assert!(is_full(&error), "{error}");
    }
}
