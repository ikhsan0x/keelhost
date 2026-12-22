-- One PostgreSQL server per app (ADR-0019). Its files are in a volume on
-- the host and outlive this row; so does its password, sealed in `secrets`
-- under the scope `db:<app>`, or the files could not be used again.
CREATE TABLE databases (
    app_slug   TEXT PRIMARY KEY REFERENCES apps(slug) ON DELETE CASCADE,
    size_mib   INTEGER NOT NULL,
    memory_mib INTEGER NOT NULL,
    -- When the server first answered. Only from then on does the app get
    -- its address, and the monitor expect it to run.
    started_at INTEGER,
    -- The newest dump the helper keeps.
    dumped_at  INTEGER,
    dump_bytes INTEGER,
    -- Why the last attempt to dump failed.
    dump_error TEXT CHECK (dump_error IS NULL OR length(dump_error) <= 4096),
    created_at INTEGER NOT NULL
) STRICT;
