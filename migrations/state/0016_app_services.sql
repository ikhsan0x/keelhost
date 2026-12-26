-- MariaDB as a second database engine, and a Redis per app (ADR-0027).
ALTER TABLE databases ADD COLUMN engine TEXT NOT NULL DEFAULT 'postgres'
    CHECK (engine IN ('postgres', 'mariadb'));

-- One Redis per app. It keeps nothing on disk. Its password is sealed in
-- `secrets` under the scope `cache:<app>`.
CREATE TABLE caches (
    app_slug   TEXT PRIMARY KEY REFERENCES apps(slug) ON DELETE CASCADE,
    memory_mib INTEGER NOT NULL,
    -- When it first answered. Only from then on does the app get its
    -- address, and the monitor expect it to run.
    started_at INTEGER,
    created_at INTEGER NOT NULL
) STRICT;
