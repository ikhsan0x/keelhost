-- Webhooks that tell the panel about a push (ADR-0035). The address of one
-- ends in its public_id. The secret that proves the sender is sealed in
-- `secrets` (scope `hook:<app>`).

CREATE TABLE push_webhooks (
    app_slug        TEXT PRIMARY KEY REFERENCES apps(slug) ON DELETE CASCADE,
    public_id       TEXT NOT NULL UNIQUE,
    created_at      INTEGER NOT NULL,
    -- When the Git host last proved itself, and when something else tried.
    last_ok_at      INTEGER,
    last_refused_at INTEGER
) STRICT;
