-- Phase 1 (MVP): accounts, sessions, secrets, settings, and the columns the
-- deploy workflow and job engine need.

CREATE TABLE users (
    id             INTEGER PRIMARY KEY,
    username       TEXT NOT NULL UNIQUE CHECK (length(username) BETWEEN 1 AND 64),
    password_hash  TEXT NOT NULL,
    totp_sealed    BLOB NOT NULL,
    totp_last_step INTEGER NOT NULL DEFAULT 0,
    created_at     INTEGER NOT NULL
) STRICT;

-- Single-use recovery codes, stored as SHA-256 hashes.
CREATE TABLE recovery_codes (
    user_id   INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    code_hash TEXT NOT NULL,
    used_at   INTEGER,
    PRIMARY KEY (user_id, code_hash)
) STRICT;

-- Sessions are looked up by the SHA-256 of the cookie value.
CREATE TABLE sessions (
    token_hash TEXT PRIMARY KEY,
    user_id    INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    created_at INTEGER NOT NULL,
    last_seen  INTEGER NOT NULL,
    expires_at INTEGER NOT NULL,
    step_up_at INTEGER
) STRICT;

CREATE INDEX sessions_by_user ON sessions(user_id);

-- Failed-login counters for progressive lockout, keyed by account.
CREATE TABLE login_throttle (
    key          TEXT PRIMARY KEY,
    failures     INTEGER NOT NULL,
    locked_until INTEGER NOT NULL,
    updated_at   INTEGER NOT NULL
) STRICT;

-- One-time tokens for first setup. pending_totp holds the sealed TOTP
-- secret shown during setup until the first account is created.
CREATE TABLE bootstrap_tokens (
    token_hash   TEXT PRIMARY KEY,
    expires_at   INTEGER NOT NULL,
    used_at      INTEGER,
    pending_totp BLOB
) STRICT;

-- Encrypted values (app env vars, API tokens). Never logged or returned.
CREATE TABLE secrets (
    scope      TEXT NOT NULL,
    name       TEXT NOT NULL,
    sealed     BLOB NOT NULL,
    updated_at INTEGER NOT NULL,
    PRIMARY KEY (scope, name)
) STRICT;

CREATE TABLE settings (
    key   TEXT PRIMARY KEY,
    value TEXT NOT NULL
) STRICT;

ALTER TABLE apps ADD COLUMN limits_json TEXT NOT NULL
    DEFAULT '{"memory_mib":256,"cpu_millis":500,"pids":256}';

ALTER TABLE deployments ADD COLUMN host_port INTEGER;
ALTER TABLE deployments ADD COLUMN error TEXT;

ALTER TABLE jobs ADD COLUMN app_slug TEXT;
ALTER TABLE jobs ADD COLUMN run_after INTEGER NOT NULL DEFAULT 0;
ALTER TABLE jobs ADD COLUMN last_error TEXT;

CREATE INDEX deployments_by_app ON deployments(app_slug, id);
