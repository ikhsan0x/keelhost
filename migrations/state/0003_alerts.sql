-- Phase 2: alerts raised by the monitor. At most one open alert per key
-- (kind, plus the app for per-app alerts); resolving sets resolved_at.

CREATE TABLE alerts (
    id          INTEGER PRIMARY KEY,
    key         TEXT NOT NULL CHECK (length(key) BETWEEN 1 AND 128),
    kind        TEXT NOT NULL,
    subject     TEXT NOT NULL,
    message     TEXT NOT NULL,
    opened_at   INTEGER NOT NULL,
    resolved_at INTEGER
) STRICT;

CREATE UNIQUE INDEX alerts_one_open ON alerts(key) WHERE resolved_at IS NULL;
CREATE INDEX alerts_by_opened ON alerts(opened_at);
