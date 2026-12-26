-- App volumes in a backup (ADR-0021). One row per volume and run, written
-- as soon as that volume is done. No reference to `apps`: the volume of a
-- deleted app is still there and is still backed up.

CREATE TABLE backup_volumes (
    run_id        INTEGER NOT NULL REFERENCES backup_runs(id) ON DELETE CASCADE,
    app_slug      TEXT NOT NULL,
    -- NULL: this volume could not be backed up, and `note` says why.
    snapshot_id   TEXT CHECK (snapshot_id IS NULL OR length(snapshot_id) = 64),
    files         INTEGER NOT NULL DEFAULT 0,
    bytes         INTEGER NOT NULL DEFAULT 0,
    bytes_added   INTEGER NOT NULL DEFAULT 0,
    -- Nothing could write to the volume while it was read.
    consistent    INTEGER NOT NULL DEFAULT 0 CHECK (consistent IN (0, 1)),
    note          TEXT CHECK (note IS NULL OR length(note) <= 4096),
    PRIMARY KEY (run_id, app_slug)
) STRICT;
