//! SQLite access. `state.db` (control data) and `metrics.db` (samples) are
//! separate files so metric writes never contend with the control-plane
//! writer.
//!
//! [`Store`] owns one connection behind a mutex: every read and write goes
//! through it, so there is exactly one writer and transactions never
//! interleave. Calls are blocking; async callers use `spawn_blocking`.

pub mod alerts;
pub mod app_edit;
pub mod apps;
pub mod audit;
pub mod auth;
pub mod auto_deploy;
pub mod backups;
pub mod caches;
pub mod databases;
pub mod jobs;
pub mod kv;
pub mod metrics;
pub mod schedules;

pub use metrics::MetricsDb;

use std::path::Path;
use std::sync::{Mutex, MutexGuard};
use std::time::{SystemTime, UNIX_EPOCH};

use rusqlite::Connection;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum StoreError {
    #[error("database error: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("stored JSON is invalid: {0}")]
    Json(#[from] serde_json::Error),
    #[error("migration {name} failed: {source}")]
    Migration {
        name: &'static str,
        source: rusqlite::Error,
    },
    #[error("database is newer than this build (unknown migration {0})")]
    UnknownMigration(String),
    #[error("{0} already exists")]
    AlreadyExists(String),
    #[error("{0} not found")]
    NotFound(String),
    #[error("audit chain is broken at event {0}")]
    AuditChainBroken(i64),
    #[error("no free app port left in the configured range")]
    NoFreePort,
}

pub type Result<T> = std::result::Result<T, StoreError>;

/// Versioned migrations for `state.db`, applied in order.
pub const STATE_MIGRATIONS: &[(&str, &str)] = &[
    (
        "0001_init",
        include_str!("../../../migrations/state/0001_init.sql"),
    ),
    (
        "0002_mvp",
        include_str!("../../../migrations/state/0002_mvp.sql"),
    ),
    (
        "0003_alerts",
        include_str!("../../../migrations/state/0003_alerts.sql"),
    ),
    (
        "0004_builds",
        include_str!("../../../migrations/state/0004_builds.sql"),
    ),
    (
        "0005_backups",
        include_str!("../../../migrations/state/0005_backups.sql"),
    ),
    (
        "0006_volumes",
        include_str!("../../../migrations/state/0006_volumes.sql"),
    ),
    (
        "0007_rollback",
        include_str!("../../../migrations/state/0007_rollback.sql"),
    ),
    (
        "0008_stopped",
        include_str!("../../../migrations/state/0008_stopped.sql"),
    ),
    (
        "0009_schedules",
        include_str!("../../../migrations/state/0009_schedules.sql"),
    ),
    (
        "0010_databases",
        include_str!("../../../migrations/state/0010_databases.sql"),
    ),
    (
        "0016_app_services",
        include_str!("../../../migrations/state/0016_app_services.sql"),
    ),
];

/// Versioned migrations for `metrics.db`, applied in order.
pub const METRICS_MIGRATIONS: &[(&str, &str)] = &[
    (
        "0001_init",
        include_str!("../../../migrations/metrics/0001_init.sql"),
    ),
    (
        "0002_probes",
        include_str!("../../../migrations/metrics/0002_probes.sql"),
    ),
    (
        "0003_volumes",
        include_str!("../../../migrations/metrics/0003_volumes.sql"),
    ),
];

/// Connection pragmas applied to both databases on open.
pub const PRAGMAS: &str = "PRAGMA journal_mode=WAL;\n\
PRAGMA synchronous=NORMAL;\n\
PRAGMA foreign_keys=ON;\n\
PRAGMA busy_timeout=5000;";

/// Unix seconds.
pub fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX))
        .unwrap_or(0)
}

/// The control-plane database.
#[derive(Debug)]
pub struct Store {
    conn: Mutex<Connection>,
}

impl Store {
    /// Opens (creating if needed) `state.db` at `path` and migrates it.
    pub fn open(path: &Path) -> Result<Self> {
        Self::from_connection(Connection::open(path)?)
    }

    /// An in-memory database, for tests.
    pub fn open_in_memory() -> Result<Self> {
        Self::from_connection(Connection::open_in_memory()?)
    }

    fn from_connection(mut conn: Connection) -> Result<Self> {
        conn.execute_batch(PRAGMAS)?;
        migrate(&mut conn, STATE_MIGRATIONS)?;
        Ok(Self {
            conn: Mutex::new(conn),
        })
    }

    /// The connection. A panic while holding the lock cannot leave a
    /// transaction half-applied (SQLite rolls back), so poisoning is ignored.
    pub(crate) fn conn(&self) -> MutexGuard<'_, Connection> {
        self.conn.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// Applies every migration not yet recorded, each in its own transaction.
pub fn migrate(conn: &mut Connection, migrations: &[(&'static str, &str)]) -> Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS schema_migrations (
            name       TEXT PRIMARY KEY,
            applied_at INTEGER NOT NULL
        ) STRICT;",
    )?;
    let applied: Vec<String> = {
        let mut stmt = conn.prepare("SELECT name FROM schema_migrations ORDER BY name")?;
        let rows = stmt.query_map([], |r| r.get(0))?;
        rows.collect::<std::result::Result<_, _>>()?
    };
    if let Some(unknown) = applied
        .iter()
        .find(|a| !migrations.iter().any(|(n, _)| n == a))
    {
        return Err(StoreError::UnknownMigration(unknown.clone()));
    }
    for (name, sql) in migrations {
        if applied.iter().any(|a| a == name) {
            continue;
        }
        let tx = conn.transaction()?;
        tx.execute_batch(sql)
            .and_then(|()| {
                tx.execute(
                    "INSERT INTO schema_migrations (name, applied_at) VALUES (?1, ?2)",
                    (name, now()),
                )
                .map(|_| ())
            })
            .map_err(|source| StoreError::Migration { name, source })?;
        tx.commit()?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_table_is_strict() {
        for (name, sql) in STATE_MIGRATIONS.iter().chain(METRICS_MIGRATIONS) {
            let creates = sql.matches("CREATE TABLE").count();
            let stricts = sql.matches(") STRICT;").count();
            assert_eq!(creates, stricts, "{name}: every table must be STRICT");
        }
    }

    #[test]
    fn migrations_apply_once_and_reopen_cleanly() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.db");
        drop(Store::open(&path).unwrap());
        let store = Store::open(&path).unwrap();
        let n: i64 = store
            .conn()
            .query_row("SELECT count(*) FROM schema_migrations", [], |r| r.get(0))
            .unwrap();
        assert_eq!(n, STATE_MIGRATIONS.len() as i64);
    }

    #[test]
    fn refuses_a_database_from_a_newer_build() {
        let mut conn = Connection::open_in_memory().unwrap();
        migrate(&mut conn, STATE_MIGRATIONS).unwrap();
        conn.execute(
            "INSERT INTO schema_migrations VALUES ('9999_future', 0)",
            [],
        )
        .unwrap();
        assert!(matches!(
            migrate(&mut conn, STATE_MIGRATIONS),
            Err(StoreError::UnknownMigration(_))
        ));
    }
}
