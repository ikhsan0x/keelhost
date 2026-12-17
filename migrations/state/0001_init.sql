-- state.db: control-plane data. One writer task owns all writes
-- (BEGIN IMMEDIATE, busy_timeout 5s). Metrics live in metrics.db.

CREATE TABLE apps (
    slug          TEXT PRIMARY KEY CHECK (length(slug) BETWEEN 1 AND 32),
    source_json   TEXT NOT NULL,
    internal_port INTEGER NOT NULL CHECK (internal_port BETWEEN 1 AND 65535),
    created_at    INTEGER NOT NULL,
    updated_at    INTEGER NOT NULL
) STRICT;

CREATE TABLE app_domains (
    hostname TEXT PRIMARY KEY,
    app_slug TEXT NOT NULL REFERENCES apps(slug) ON DELETE CASCADE
) STRICT;

CREATE TABLE deployments (
    id           INTEGER PRIMARY KEY,
    app_slug     TEXT NOT NULL REFERENCES apps(slug) ON DELETE CASCADE,
    state        TEXT NOT NULL,
    image_digest TEXT,
    created_at   INTEGER NOT NULL,
    finished_at  INTEGER
) STRICT;

CREATE TABLE jobs (
    id          INTEGER PRIMARY KEY,
    kind_json   TEXT NOT NULL,
    state       TEXT NOT NULL,
    attempts    INTEGER NOT NULL DEFAULT 0,
    plan_hash   TEXT,
    created_at  INTEGER NOT NULL,
    updated_at  INTEGER NOT NULL
) STRICT;

CREATE INDEX jobs_by_state ON jobs(state, id);

-- Tamper-evident audit log: every event stores the hash of the previous one.
CREATE TABLE audit_events (
    seq        INTEGER PRIMARY KEY,
    at         INTEGER NOT NULL,
    actor      TEXT NOT NULL,
    action     TEXT NOT NULL,
    target     TEXT NOT NULL,
    detail     TEXT NOT NULL,
    prev_hash  TEXT NOT NULL,
    hash       TEXT NOT NULL UNIQUE
) STRICT;
