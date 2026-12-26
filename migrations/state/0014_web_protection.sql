-- What Caddy does for an app before a request reaches it (ADR-0029).

-- An app without a row has the defaults: protected, open to everyone.
CREATE TABLE app_web_protection (
    app_slug        TEXT PRIMARY KEY REFERENCES apps(slug) ON DELETE CASCADE,
    enabled         INTEGER NOT NULL CHECK (enabled IN (0, 1)),
    -- JSON array of addresses and networks; empty means everyone.
    allow_from_json TEXT NOT NULL,
    updated_at      INTEGER NOT NULL
) STRICT;
