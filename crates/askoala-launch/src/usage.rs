//! Usage history and frecency, stored in the shared state database.

use std::{
    collections::HashMap,
    path::Path,
    sync::Mutex,
    time::{SystemTime, UNIX_EPOCH},
};

use rusqlite::{Connection, params};
use tracing::warn;

/// A launch counts half as much after this many seconds.
const HALF_LIFE_SECS: f64 = 7.0 * 24.0 * 3600.0;
/// Older events no longer influence ranking and are pruned.
const RETENTION_SECS: i64 = 90 * 24 * 3600;

#[must_use]
pub fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| {
            i64::try_from(elapsed.as_secs()).unwrap_or(i64::MAX)
        })
}

/// Sum of `0.5^(age / half-life)` over all uses: frequent and recent wins.
#[must_use]
pub fn frecency(uses: &[i64], now: i64) -> f64 {
    uses.iter()
        .map(|at| {
            #[allow(clippy::cast_precision_loss, reason = "ages fit easily in f64")]
            let age = (now - at).max(0) as f64;
            0.5_f64.powf(age / HALF_LIFE_SECS)
        })
        .sum()
}

pub struct Usage {
    connection: Option<Mutex<Connection>>,
    /// item key → use timestamps; mirrors the table for fast ranking.
    events: Mutex<HashMap<String, Vec<i64>>>,
}

impl Usage {
    /// Opens the `launch_usage` table in the state database. Failures are
    /// logged and leave an in-memory history, so launching keeps working.
    #[must_use]
    pub fn open(database: &Path) -> Self {
        match Self::try_open(database) {
            Ok(usage) => usage,
            Err(error) => {
                warn!(%error, "usage history unavailable; ranking without it");
                Self::in_memory()
            }
        }
    }

    #[must_use]
    pub fn in_memory() -> Self {
        Self {
            connection: None,
            events: Mutex::default(),
        }
    }

    fn try_open(database: &Path) -> rusqlite::Result<Self> {
        let connection = Connection::open(database)?;
        connection.busy_timeout(std::time::Duration::from_secs(2))?;
        connection.execute_batch(
            "CREATE TABLE IF NOT EXISTS launch_usage (
                 item TEXT NOT NULL,
                 used_at INTEGER NOT NULL
             );
             CREATE INDEX IF NOT EXISTS launch_usage_item ON launch_usage(item);",
        )?;
        connection.execute(
            "DELETE FROM launch_usage WHERE used_at < ?1",
            [now() - RETENTION_SECS],
        )?;
        let mut events: HashMap<String, Vec<i64>> = HashMap::new();
        {
            let mut statement = connection.prepare("SELECT item, used_at FROM launch_usage")?;
            let rows =
                statement.query_map([], |row| Ok((row.get::<_, String>(0)?, row.get(1)?)))?;
            for row in rows {
                let (item, used_at) = row?;
                events.entry(item).or_default().push(used_at);
            }
        }
        Ok(Self {
            connection: Some(Mutex::new(connection)),
            events: Mutex::new(events),
        })
    }

    pub fn record(&self, item: &str, at: i64) {
        if let Ok(mut events) = self.events.lock() {
            events.entry(item.to_owned()).or_default().push(at);
        }
        if let Some(connection) = &self.connection
            && let Ok(connection) = connection.lock()
            && let Err(error) = connection.execute(
                "INSERT INTO launch_usage (item, used_at) VALUES (?1, ?2)",
                params![item, at],
            )
        {
            warn!(%error, item, "failed to record usage");
        }
    }

    #[must_use]
    pub fn scores(&self, now: i64) -> HashMap<String, f64> {
        self.events
            .lock()
            .map(|events| {
                events
                    .iter()
                    .map(|(item, uses)| (item.clone(), frecency(uses, now)))
                    .collect()
            })
            .unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::{HALF_LIFE_SECS, Usage, frecency};

    #[test]
    #[allow(clippy::cast_possible_truncation, reason = "constant fits")]
    fn frecency_halves_per_half_life_and_adds_up() {
        let week = HALF_LIFE_SECS as i64;
        let now = 100 * week;
        assert!((frecency(&[now], now) - 1.0).abs() < 1e-9);
        assert!((frecency(&[now - week], now) - 0.5).abs() < 1e-9);
        // Frequency can outweigh recency: three uses a week ago (1.5) beat
        // one use today (1.0), but not three uses a month ago (~0.15).
        assert!(frecency(&[now - week; 3], now) > frecency(&[now], now));
        assert!(frecency(&[now - 4 * week; 3], now) < frecency(&[now], now));
        assert!(frecency(&[], now).abs() < 1e-12);
    }

    #[test]
    fn records_persist_across_reopen() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.sqlite");
        Usage::open(&path).record("app:firefox.desktop", 1000);
        let reopened = Usage::open(&path);
        let scores = reopened.scores(super::now());
        // Older than retention: pruned on open.
        assert!(!scores.contains_key("app:firefox.desktop"));
        reopened.record("app:zed.desktop", super::now());
        let scores = Usage::open(&path).scores(super::now());
        assert!(scores["app:zed.desktop"] > 0.99);
    }
}
