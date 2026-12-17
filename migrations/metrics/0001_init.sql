-- metrics.db: kept apart from state.db so sample writes never contend with
-- the control-plane writer. One wide row per timestamp: 17,280 rows/day at
-- 5 s (10 s in low-memory mode). Retention deletes in batches, then runs
-- PRAGMA wal_checkpoint(TRUNCATE).

CREATE TABLE host_samples (
    at            INTEGER PRIMARY KEY,
    cpu_pct       REAL NOT NULL,
    load1         REAL NOT NULL,
    mem_used      INTEGER NOT NULL,
    mem_total     INTEGER NOT NULL,
    swap_used     INTEGER NOT NULL,
    disk_used     INTEGER NOT NULL,
    disk_total    INTEGER NOT NULL,
    net_rx_bytes  INTEGER NOT NULL,
    net_tx_bytes  INTEGER NOT NULL
) STRICT;

-- Per-container stats for one timestamp, packed as JSON to keep one row
-- per sample instead of one row per container per metric.
CREATE TABLE container_samples (
    at          INTEGER PRIMARY KEY,
    stats_json  TEXT NOT NULL
) STRICT;
