//! SQLite access. `state.db` (control data) and `metrics.db` (samples) are separate files so metric writes never contend with the control-plane writer.
//!
//! Phase 0 skeleton: the public surface is intentionally small until the
//! MVP work for this crate starts.

use thiserror::Error;

#[derive(Debug, Error)]
pub enum StoreError {
    #[error("not implemented yet: {0}")]
    NotImplemented(&'static str),
}

/// Versioned migrations for `state.db`, applied in order.
pub const STATE_MIGRATIONS: &[(&str, &str)] = &[(
    "0001_init",
    include_str!("../../../migrations/state/0001_init.sql"),
)];

/// Versioned migrations for `metrics.db`, applied in order.
pub const METRICS_MIGRATIONS: &[(&str, &str)] = &[(
    "0001_init",
    include_str!("../../../migrations/metrics/0001_init.sql"),
)];

/// Connection pragmas applied to both databases on open.
pub const PRAGMAS: &str = "PRAGMA journal_mode=WAL;\n\
PRAGMA synchronous=NORMAL;\n\
PRAGMA foreign_keys=ON;\n\
PRAGMA busy_timeout=5000;";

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
}
