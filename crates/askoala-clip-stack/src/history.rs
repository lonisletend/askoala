//! Text and image clipboard history in its own private `SQLite` file
//! (`docs/design.md` 8.2). Images are stored as private files next to the
//! database and unlinked whenever their row is deleted, pruned or cleared.

use std::{
    fs::OpenOptions,
    io::Write as _,
    os::unix::fs::{OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
    sync::{Mutex, MutexGuard},
    time::Duration,
};

use rusqlite::{Connection, OptionalExtension, params};

/// Maximum image payload stored per entry (8 MiB).
pub const MAX_IMAGE_BYTES: usize = 8 * 1024 * 1024;

/// Limits applied on every insert.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Limits {
    pub max_items: usize,
    pub retention_secs: i64,
    pub max_item_bytes: usize,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ClipKind {
    Text,
    Image {
        mime: String,
        path: PathBuf,
        width: u32,
        height: u32,
        byte_size: usize,
    },
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Clip {
    pub id: i64,
    pub kind: ClipKind,
    pub text: String,
    pub source_app: String,
    pub first_copied: i64,
    pub last_copied: i64,
    pub copies: i64,
}

pub struct History {
    connection: Mutex<Connection>,
    limits: Mutex<Limits>,
    images_dir: Option<PathBuf>,
}

/// FNV-1a: a stable, dependency-free key for deduplication. Equal hashes
/// are confirmed by comparing the payload.
fn fingerprint(bytes: &[u8]) -> i64 {
    let hash = bytes.iter().fold(0xcbf2_9ce4_8422_2325_u64, |hash, byte| {
        (hash ^ u64::from(*byte)).wrapping_mul(0x0100_0000_01b3)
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
        let images_dir = path.parent().map(|dir| dir.join("clipboard-images"));
        Self::with_connection(connection, limits, images_dir)
    }

    /// # Errors
    ///
    /// Returns the `SQLite` error.
    pub fn in_memory(limits: Limits) -> rusqlite::Result<Self> {
        Self::with_connection(Connection::open_in_memory()?, limits, None)
    }

    /// In-memory database paired with a directory for image files (for tests).
    ///
    /// # Errors
    ///
    /// Returns the `SQLite` error.
    pub fn in_memory_with_images(limits: Limits, images_dir: PathBuf) -> rusqlite::Result<Self> {
        Self::with_connection(Connection::open_in_memory()?, limits, Some(images_dir))
    }

    fn with_connection(
        connection: Connection,
        limits: Limits,
        images_dir: Option<PathBuf>,
    ) -> rusqlite::Result<Self> {
        connection.busy_timeout(Duration::from_secs(2))?;
        Self::create(&connection)?;
        Ok(Self {
            connection: Mutex::new(connection),
            limits: Mutex::new(limits),
            images_dir,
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
                 copies INTEGER NOT NULL,
                 kind TEXT NOT NULL DEFAULT 'text',
                 mime TEXT NOT NULL DEFAULT '',
                 image_path TEXT NOT NULL DEFAULT '',
                 image_width INTEGER NOT NULL DEFAULT 0,
                 image_height INTEGER NOT NULL DEFAULT 0,
                 byte_size INTEGER NOT NULL DEFAULT 0
             );
             CREATE INDEX IF NOT EXISTS clips_hash ON clips(hash);
             CREATE INDEX IF NOT EXISTS clips_last ON clips(last_copied);
             CREATE TABLE IF NOT EXISTS clip_settings (
                 key TEXT PRIMARY KEY,
                 value TEXT NOT NULL
             );",
        )?;
        Self::migrate(connection)
    }

    /// Adds image columns to databases created before image history existed.
    fn migrate(connection: &Connection) -> rusqlite::Result<()> {
        let mut stmt = connection.prepare("PRAGMA table_info(clips)")?;
        let columns: Vec<String> = stmt
            .query_map([], |row| row.get::<_, String>(1))?
            .collect::<rusqlite::Result<_>>()?;
        let additions = [
            ("kind", "TEXT NOT NULL DEFAULT 'text'"),
            ("mime", "TEXT NOT NULL DEFAULT ''"),
            ("image_path", "TEXT NOT NULL DEFAULT ''"),
            ("image_width", "INTEGER NOT NULL DEFAULT 0"),
            ("image_height", "INTEGER NOT NULL DEFAULT 0"),
            ("byte_size", "INTEGER NOT NULL DEFAULT 0"),
        ];
        for (name, definition) in additions {
            if !columns.iter().any(|column| column == name) {
                connection.execute(
                    &format!("ALTER TABLE clips ADD COLUMN {name} {definition}"),
                    [],
                )?;
            }
        }
        Ok(())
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
        let hash = fingerprint(text.as_bytes());
        let mut connection = self.connection();
        let transaction = connection.transaction()?;
        let existing: Option<i64> = transaction
            .query_row(
                "SELECT id FROM clips WHERE kind = 'text' AND hash = ?1 AND text = ?2",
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
                    "INSERT INTO clips(hash, text, source_app, first_copied, last_copied, copies, kind, byte_size)
                     VALUES (?1, ?2, ?3, ?4, ?4, 1, 'text', ?5)",
                    params![hash, text, source_app, now, i64::try_from(text.len()).unwrap_or(i64::MAX)],
                )?;
            }
        }
        let removed = Self::prune_in(&transaction, self.limits(), now)?;
        transaction.commit()?;
        remove_files(&removed);
        Ok(true)
    }

    /// Adds an image, or moves an identical entry to the top. Returns false
    /// when the payload is empty, too large, unsupported or image storage is
    /// unavailable.
    ///
    /// # Errors
    ///
    /// Returns the `SQLite` error.
    pub fn record_image(
        &self,
        mime: &str,
        data: &[u8],
        source_app: &str,
        now: i64,
    ) -> rusqlite::Result<bool> {
        let Some(extension) = image_extension(mime) else {
            return Ok(false);
        };
        if data.is_empty() || data.len() > MAX_IMAGE_BYTES {
            return Ok(false);
        }
        let Some(images_dir) = &self.images_dir else {
            return Ok(false);
        };
        let hash = fingerprint(data);
        let byte_size = i64::try_from(data.len()).unwrap_or(i64::MAX);
        let mut connection = self.connection();
        let transaction = connection.transaction()?;

        let mut stmt = transaction.prepare(
            "SELECT id, image_path FROM clips
             WHERE kind = 'image' AND hash = ?1 AND byte_size = ?2",
        )?;
        let candidates: Vec<(i64, String)> = stmt
            .query_map(params![hash, byte_size], |row| {
                Ok((row.get(0)?, row.get(1)?))
            })?
            .collect::<rusqlite::Result<_>>()?;
        drop(stmt);

        let existing = candidates.into_iter().find_map(|(id, path)| {
            std::fs::read(&path)
                .ok()
                .filter(|existing| existing.as_slice() == data)
                .map(|_| id)
        });

        if let Some(id) = existing {
            transaction.execute(
                "UPDATE clips SET last_copied = ?2, copies = copies + 1,
                     source_app = CASE WHEN ?3 = '' THEN source_app ELSE ?3 END
                 WHERE id = ?1",
                params![id, now, source_app],
            )?;
        } else {
            let Ok(file_path) = write_image_file(images_dir, hash, now, extension, data) else {
                return Ok(false);
            };
            let (width, height) = image_dimensions(mime, data).unwrap_or((0, 0));
            transaction.execute(
                "INSERT INTO clips(
                     hash, text, source_app, first_copied, last_copied, copies,
                     kind, mime, image_path, image_width, image_height, byte_size
                 ) VALUES (?1, '', ?2, ?3, ?3, 1, 'image', ?4, ?5, ?6, ?7, ?8)",
                params![
                    hash,
                    source_app,
                    now,
                    mime,
                    file_path.to_string_lossy().as_ref(),
                    i64::from(width),
                    i64::from(height),
                    byte_size,
                ],
            )?;
        }
        let removed = Self::prune_in(&transaction, self.limits(), now)?;
        transaction.commit()?;
        remove_files(&removed);
        Ok(true)
    }

    fn prune_in(
        connection: &Connection,
        limits: Limits,
        now: i64,
    ) -> rusqlite::Result<Vec<PathBuf>> {
        let cutoff = now - limits.retention_secs;
        let max_items = i64::try_from(limits.max_items).unwrap_or(i64::MAX);
        let mut stmt = connection.prepare(
            "SELECT image_path FROM clips
             WHERE kind = 'image' AND image_path != '' AND (
                 last_copied < ?1 OR id NOT IN (
                     SELECT id FROM clips WHERE last_copied >= ?1
                     ORDER BY last_copied DESC, id DESC LIMIT ?2
                 )
             )",
        )?;
        let removed: Vec<PathBuf> = stmt
            .query_map(params![cutoff, max_items], |row| {
                row.get::<_, String>(0).map(PathBuf::from)
            })?
            .collect::<rusqlite::Result<_>>()?;
        drop(stmt);

        connection.execute("DELETE FROM clips WHERE last_copied < ?1", [cutoff])?;
        connection.execute(
            "DELETE FROM clips WHERE id NOT IN
                 (SELECT id FROM clips ORDER BY last_copied DESC, id DESC LIMIT ?1)",
            [max_items],
        )?;
        Ok(removed)
    }

    /// Applies retention, e.g. at startup.
    ///
    /// # Errors
    ///
    /// Returns the `SQLite` error.
    pub fn prune(&self, now: i64) -> rusqlite::Result<()> {
        let removed = Self::prune_in(&self.connection(), self.limits(), now)?;
        remove_files(&removed);
        Ok(())
    }

    /// Newest first.
    ///
    /// # Errors
    ///
    /// Returns the `SQLite` error.
    pub fn all(&self) -> rusqlite::Result<Vec<Clip>> {
        let connection = self.connection();
        let mut statement = connection.prepare(
            "SELECT id, text, source_app, first_copied, last_copied, copies,
                    kind, mime, image_path, image_width, image_height, byte_size
             FROM clips ORDER BY last_copied DESC, id DESC",
        )?;
        let rows = statement.query_map([], row_to_clip)?;
        rows.collect()
    }

    /// # Errors
    ///
    /// Returns the `SQLite` error.
    pub fn get(&self, id: i64) -> rusqlite::Result<Option<String>> {
        self.connection()
            .query_row(
                "SELECT text FROM clips WHERE id = ?1 AND kind = 'text'",
                [id],
                |row| row.get(0),
            )
            .optional()
    }

    /// # Errors
    ///
    /// Returns the `SQLite` error.
    pub fn get_clip(&self, id: i64) -> rusqlite::Result<Option<Clip>> {
        self.connection()
            .query_row(
                "SELECT id, text, source_app, first_copied, last_copied, copies,
                        kind, mime, image_path, image_width, image_height, byte_size
                 FROM clips WHERE id = ?1",
                [id],
                row_to_clip,
            )
            .optional()
    }

    /// # Errors
    ///
    /// Returns the `SQLite` error.
    pub fn delete(&self, id: i64) -> rusqlite::Result<()> {
        let connection = self.connection();
        let image_path: Option<String> = connection
            .query_row(
                "SELECT image_path FROM clips WHERE id = ?1 AND kind = 'image' AND image_path != ''",
                [id],
                |row| row.get(0),
            )
            .optional()?;
        connection.execute("DELETE FROM clips WHERE id = ?1", [id])?;
        if let Some(path) = image_path {
            let _ = std::fs::remove_file(path);
        }
        Ok(())
    }

    /// Deletes every entry and compacts the file so the text and images are
    /// gone from disk, not only unlinked.
    ///
    /// # Errors
    ///
    /// Returns the `SQLite` error.
    pub fn clear(&self) -> rusqlite::Result<()> {
        let connection = self.connection();
        let mut stmt = connection
            .prepare("SELECT image_path FROM clips WHERE kind = 'image' AND image_path != ''")?;
        let removed: Vec<PathBuf> = stmt
            .query_map([], |row| row.get::<_, String>(0).map(PathBuf::from))?
            .collect::<rusqlite::Result<_>>()?;
        drop(stmt);

        connection.execute("DELETE FROM clips", [])?;
        connection.execute_batch("PRAGMA wal_checkpoint(TRUNCATE); VACUUM;")?;
        remove_files(&removed);
        if let Some(dir) = &self.images_dir
            && let Ok(entries) = std::fs::read_dir(dir)
        {
            for entry in entries.flatten() {
                let _ = std::fs::remove_file(entry.path());
            }
        }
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

fn row_to_clip(row: &rusqlite::Row<'_>) -> rusqlite::Result<Clip> {
    let kind_name: String = row.get(6)?;
    let kind = if kind_name == "image" {
        ClipKind::Image {
            mime: row.get(7)?,
            path: PathBuf::from(row.get::<_, String>(8)?),
            width: u32::try_from(row.get::<_, i64>(9)?).unwrap_or(0),
            height: u32::try_from(row.get::<_, i64>(10)?).unwrap_or(0),
            byte_size: usize::try_from(row.get::<_, i64>(11)?).unwrap_or(0),
        }
    } else {
        ClipKind::Text
    };
    Ok(Clip {
        id: row.get(0)?,
        kind,
        text: row.get(1)?,
        source_app: row.get(2)?,
        first_copied: row.get(3)?,
        last_copied: row.get(4)?,
        copies: row.get(5)?,
    })
}

fn image_extension(mime: &str) -> Option<&'static str> {
    match mime {
        "image/png" => Some("png"),
        "image/jpeg" => Some("jpg"),
        "image/webp" => Some("webp"),
        _ => None,
    }
}

fn write_image_file(
    dir: &Path,
    hash: i64,
    now: i64,
    extension: &str,
    data: &[u8],
) -> std::io::Result<PathBuf> {
    std::fs::create_dir_all(dir)?;
    let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700));
    let hash_hex = u64::from_ne_bytes(hash.to_ne_bytes());
    for attempt in 0_u32..16 {
        let name = if attempt == 0 {
            format!("{now}-{hash_hex:016x}.{extension}")
        } else {
            format!("{now}-{hash_hex:016x}-{attempt}.{extension}")
        };
        let path = dir.join(name);
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&path)
        {
            Ok(mut file) => {
                file.write_all(data)?;
                return Ok(path);
            }
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error),
        }
    }
    Err(std::io::Error::new(
        std::io::ErrorKind::AlreadyExists,
        "could not allocate unique image filename",
    ))
}

fn remove_files(paths: &[PathBuf]) {
    for path in paths {
        let _ = std::fs::remove_file(path);
    }
}

/// Parses `(width, height)` from PNG/JPEG/WebP headers without full decoding.
fn image_dimensions(mime: &str, data: &[u8]) -> Option<(u32, u32)> {
    match mime {
        "image/png" => png_dimensions(data),
        "image/jpeg" => jpeg_dimensions(data),
        "image/webp" => webp_dimensions(data),
        _ => None,
    }
}

fn png_dimensions(data: &[u8]) -> Option<(u32, u32)> {
    if data.len() < 24 || &data[0..8] != b"\x89PNG\r\n\x1a\n" || &data[12..16] != b"IHDR" {
        return None;
    }
    let width = u32::from_be_bytes(data[16..20].try_into().ok()?);
    let height = u32::from_be_bytes(data[20..24].try_into().ok()?);
    Some((width, height))
}

fn jpeg_dimensions(data: &[u8]) -> Option<(u32, u32)> {
    if data.len() < 4 || data[0] != 0xff || data[1] != 0xd8 {
        return None;
    }
    let mut i = 2;
    while i + 4 <= data.len() {
        if data[i] != 0xff {
            return None;
        }
        while i < data.len() && data[i] == 0xff {
            i += 1;
        }
        if i >= data.len() {
            return None;
        }
        let marker = data[i];
        i += 1;
        if marker == 0xd9 || marker == 0xda {
            return None;
        }
        if i + 2 > data.len() {
            return None;
        }
        let length = usize::from(u16::from_be_bytes([data[i], data[i + 1]]));
        if length < 2 || i + length > data.len() {
            return None;
        }
        if matches!(
            marker,
            0xc0..=0xc3 | 0xc5..=0xc7 | 0xc9..=0xcb | 0xcd..=0xcf
        ) && length >= 7
        {
            let height = u32::from(u16::from_be_bytes([data[i + 3], data[i + 4]]));
            let width = u32::from(u16::from_be_bytes([data[i + 5], data[i + 6]]));
            return Some((width, height));
        }
        i += length;
    }
    None
}

fn webp_dimensions(data: &[u8]) -> Option<(u32, u32)> {
    if data.len() < 30 || &data[0..4] != b"RIFF" || &data[8..12] != b"WEBP" {
        return None;
    }
    match &data[12..16] {
        b"VP8X" => {
            let w = 1 + u32::from_le_bytes([data[24], data[25], data[26], 0]);
            let h = 1 + u32::from_le_bytes([data[27], data[28], data[29], 0]);
            Some((w, h))
        }
        b"VP8 " => {
            let w = u32::from(u16::from_le_bytes([data[26], data[27]]) & 0x3fff);
            let h = u32::from(u16::from_le_bytes([data[28], data[29]]) & 0x3fff);
            Some((w, h))
        }
        b"VP8L" => {
            let bits = u32::from_le_bytes([data[21], data[22], data[23], data[24]]);
            let w = (bits & 0x3fff) + 1;
            let h = ((bits >> 14) & 0x3fff) + 1;
            Some((w, h))
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use super::{ClipKind, History, Limits};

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

    fn fake_png(width: u32, height: u32) -> Vec<u8> {
        let mut bytes = Vec::from(*b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDR");
        bytes.extend_from_slice(&width.to_be_bytes());
        bytes.extend_from_slice(&height.to_be_bytes());
        bytes.extend_from_slice(&[8, 6, 0, 0, 0]);
        bytes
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

    #[test]
    fn stores_deduplicates_and_cleans_up_images() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("clipboard.sqlite");
        let history = History::open(&path, limits()).unwrap();
        let png = fake_png(640, 480);

        assert!(
            history
                .record_image("image/png", &png, "firefox", 10)
                .unwrap()
        );
        assert!(history.record_image("image/png", &png, "", 20).unwrap());
        let clips = history.all().unwrap();
        assert_eq!(clips.len(), 1);
        assert_eq!(clips[0].copies, 2);
        let img_path = match &clips[0].kind {
            ClipKind::Image {
                mime,
                path,
                width,
                height,
                byte_size,
            } => {
                assert_eq!(mime, "image/png");
                assert_eq!((*width, *height, *byte_size), (640, 480, png.len()));
                assert!(path.is_file());
                let mode = std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
                assert_eq!(mode, 0o600);
                path.clone()
            }
            ClipKind::Text => panic!("expected image clip"),
        };

        history.delete(clips[0].id).unwrap();
        assert!(!img_path.exists(), "image file removed on delete");
    }
}
