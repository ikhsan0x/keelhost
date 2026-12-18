-- Phase 2: volume usage, one row per check, packed as JSON like
-- probe_samples.

CREATE TABLE volume_samples (
    at            INTEGER PRIMARY KEY,
    volumes_json  TEXT NOT NULL
) STRICT;
