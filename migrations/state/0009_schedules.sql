-- Scheduled tasks and automatic deploys (ADR-0018).

-- AUTOINCREMENT: the helper names a task's container after its schedule,
-- so the number of a deleted schedule must not come back.
CREATE TABLE schedules (
    id           INTEGER PRIMARY KEY AUTOINCREMENT,
    app_slug     TEXT NOT NULL REFERENCES apps(slug) ON DELETE CASCADE,
    name         TEXT NOT NULL CHECK (length(name) BETWEEN 1 AND 64),
    -- Five fields, UTC.
    cron         TEXT NOT NULL CHECK (length(cron) <= 128),
    -- JSON array: the program and its arguments. Never shell text.
    command_json TEXT NOT NULL,
    timeout_secs INTEGER NOT NULL,
    enabled      INTEGER NOT NULL DEFAULT 1,
    -- NULL while disabled.
    next_run_at  INTEGER,
    created_at   INTEGER NOT NULL,
    updated_at   INTEGER NOT NULL,
    UNIQUE (app_slug, name)
) STRICT;

CREATE INDEX schedules_due ON schedules(next_run_at) WHERE enabled = 1;

CREATE TABLE schedule_runs (
    id          INTEGER PRIMARY KEY,
    schedule_id INTEGER NOT NULL REFERENCES schedules(id) ON DELETE CASCADE,
    trigger     TEXT NOT NULL CHECK (trigger IN ('manual', 'schedule')),
    state       TEXT NOT NULL CHECK (state IN ('running', 'succeeded', 'failed')),
    started_at  INTEGER NOT NULL,
    finished_at INTEGER,
    exit_code   INTEGER,
    error       TEXT CHECK (error IS NULL OR length(error) <= 4096),
    -- JSON array of log lines, already redacted by the helper.
    output_json TEXT
) STRICT;

CREATE INDEX schedule_runs_by_schedule ON schedule_runs(schedule_id, id);
-- A schedule never runs twice at the same time.
CREATE UNIQUE INDEX schedule_runs_one_running
    ON schedule_runs(schedule_id) WHERE state = 'running';

CREATE TABLE auto_deploys (
    app_slug    TEXT PRIMARY KEY REFERENCES apps(slug) ON DELETE CASCADE,
    enabled     INTEGER NOT NULL,
    -- The last commit that was dealt with. It is not deployed again, not
    -- even when its deploy failed or was rolled back.
    seen_commit TEXT,
    checked_at  INTEGER,
    -- Why the last check could not read the branch.
    error       TEXT CHECK (error IS NULL OR length(error) <= 4096)
) STRICT;
