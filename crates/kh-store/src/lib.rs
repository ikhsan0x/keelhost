//! SQLite access. `state.db` (control data) and `metrics.db` (samples) are
//! separate files so metric writes never contend with the control-plane
//! writer.
//!
//! [`Store`] owns one connection behind a mutex: every read and write goes
//! through it, so there is exactly one writer and transactions never
//! interleave. Calls are blocking; async callers use `spawn_blocking`.

pub mod account;
pub mod alerts;
pub mod api_tokens;
pub mod app_edit;
pub mod apps;
pub mod assistant;
pub mod audit;
pub mod auth;
pub mod auto_deploy;
pub mod backups;
pub mod caches;
pub mod databases;
pub mod disk;
pub mod jobs;
pub mod kv;
pub mod metrics;
pub mod passkeys;
pub mod push_webhooks;
pub mod schedules;
pub mod web_protection;

pub use metrics::MetricsDb;

use std::path::Path;
use std::sync::{Mutex, MutexGuard};
use std::time::{SystemTime, UNIX_EPOCH};

use rusqlite::{Connection, OpenFlags};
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
        "0011_account_security",
        include_str!("../../../migrations/state/0011_account_security.sql"),
    ),
    (
        "0012_backup_volumes",
        include_str!("../../../migrations/state/0012_backup_volumes.sql"),
    ),
    (
        "0013_assistant",
        include_str!("../../../migrations/state/0013_assistant.sql"),
    ),
    (
        "0014_web_protection",
        include_str!("../../../migrations/state/0014_web_protection.sql"),
    ),
    (
        "0016_app_services",
        include_str!("../../../migrations/state/0016_app_services.sql"),
    ),
    (
        "0017_image_cleanup",
        include_str!("../../../migrations/state/0017_image_cleanup.sql"),
    ),
    (
        "0018_api_tokens",
        include_str!("../../../migrations/state/0018_api_tokens.sql"),
    ),
    (
        "0020_push_webhooks",
        include_str!("../../../migrations/state/0020_push_webhooks.sql"),
    ),
    (
        "0021_mcp_proposals",
        include_str!("../../../migrations/state/0021_mcp_proposals.sql"),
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

/// The migrations recorded in the database at `path`, without applying any
/// and without refusing a newer database. For `keel update`, which has to
/// know whether an older panel can still open it. Give it a copy: SQLite may
/// write next to the file, and `keel` runs as root.
pub fn applied_migrations(path: &Path) -> Result<Vec<String>> {
    let conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
    let mut stmt = conn.prepare("SELECT name FROM schema_migrations ORDER BY name")?;
    let rows = stmt.query_map([], |r| r.get(0))?;
    Ok(rows.collect::<std::result::Result<_, _>>()?)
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
    fn an_account_from_before_passkeys_keeps_working() {
        let mut conn = Connection::open_in_memory().unwrap();
        let before = STATE_MIGRATIONS
            .iter()
            .position(|(name, _)| *name == "0011_account_security")
            .unwrap();
        migrate(&mut conn, &STATE_MIGRATIONS[..before]).unwrap();
        conn.execute_batch(
            "INSERT INTO users (id, username, password_hash, totp_sealed, created_at)
                 VALUES (1, 'owner', 'hash', x'00', 1);
             INSERT INTO sessions (token_hash, user_id, created_at, last_seen, expires_at)
                 VALUES ('a', 1, 1, 1, 9), ('b', 1, 1, 1, 9);
             INSERT INTO bootstrap_tokens (token_hash, expires_at) VALUES ('t', 9);",
        )
        .unwrap();

        migrate(&mut conn, STATE_MIGRATIONS).unwrap();

        let id: Vec<u8> = conn
            .query_row("SELECT webauthn_id FROM users", [], |r| r.get(0))
            .unwrap();
        assert_eq!(id.len(), 32);
        let names: i64 = conn
            .query_row(
                "SELECT count(DISTINCT public_id) FROM sessions
                 WHERE length(public_id) = 16 AND signed_in_with = 'authenticator'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(names, 2, "both sessions stay, each with a name of its own");
        let purpose: String = conn
            .query_row("SELECT purpose FROM bootstrap_tokens", [], |r| r.get(0))
            .unwrap();
        assert_eq!(purpose, "setup");
    }

    #[test]
    fn applied_migrations_reads_a_newer_database_and_creates_none() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.db");
        assert!(applied_migrations(&path).is_err());
        assert!(!path.exists());
        let store = Store::open(&path).unwrap();
        store
            .conn()
            .execute(
                "INSERT INTO schema_migrations VALUES ('9999_future', 0)",
                [],
            )
            .unwrap();
        drop(store);
        let names = applied_migrations(&path).unwrap();
        assert_eq!(names.len(), STATE_MIGRATIONS.len() + 1);
        assert_eq!(names.last().unwrap(), "9999_future");
        // Nothing is left behind for the panel's user to trip over.
        assert!(!dir.path().join("state.db-wal").exists());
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
