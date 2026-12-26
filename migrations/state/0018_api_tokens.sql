-- Tokens for scripts that call the API (ADR-0034). Like a session, a token
-- is looked up by the SHA-256 of what the client sends.

CREATE TABLE api_tokens (
    id           INTEGER PRIMARY KEY,
    -- Names the token in the panel and the audit log; says nothing about it.
    public_id    TEXT NOT NULL UNIQUE,
    user_id      INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    token_hash   TEXT NOT NULL UNIQUE,
    name         TEXT NOT NULL CHECK (length(name) BETWEEN 1 AND 40),
    -- JSON array of rights, such as ["read","deploy"].
    rights_json  TEXT NOT NULL,
    -- 0: only the apps in api_token_apps, which may be none any more.
    all_apps     INTEGER NOT NULL CHECK (all_apps IN (0, 1)),
    created_at   INTEGER NOT NULL,
    expires_at   INTEGER NOT NULL,
    last_used_at INTEGER,
    UNIQUE (user_id, name)
) STRICT;

-- Rows go with their app, so a token never reaches a later app that was
-- given the same name.
CREATE TABLE api_token_apps (
    token_id INTEGER NOT NULL REFERENCES api_tokens(id) ON DELETE CASCADE,
    app_slug TEXT NOT NULL REFERENCES apps(slug) ON DELETE CASCADE,
    PRIMARY KEY (token_id, app_slug)
) STRICT;

CREATE INDEX api_token_apps_by_app ON api_token_apps(app_slug);
