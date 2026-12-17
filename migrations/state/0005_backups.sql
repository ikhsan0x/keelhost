-- Phase 2: off-site backups with restic. One row per run; the target and
-- schedule live in `settings`, the access key secret and the repository
-- password in `secrets` (sealed).

CREATE TABLE backup_runs (
    id            INTEGER PRIMARY KEY,
    trigger       TEXT NOT NULL CHECK (trigger IN ('manual', 'schedule')),
    state         TEXT NOT NULL CHECK (state IN ('running', 'succeeded', 'failed')),
    started_at    INTEGER NOT NULL,
    finished_at   INTEGER,
    snapshot_id   TEXT CHECK (snapshot_id IS NULL OR length(snapshot_id) = 64),
    bytes_added   INTEGER,
    files         INTEGER,
    error         TEXT CHECK (error IS NULL OR length(error) <= 4096)
) STRICT;

CREATE INDEX backup_runs_by_start ON backup_runs(started_at);
