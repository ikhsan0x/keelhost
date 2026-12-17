-- Phase 2: uptime probe results, one row per probe round, packed as JSON
-- like container_samples.

CREATE TABLE probe_samples (
    at            INTEGER PRIMARY KEY,
    results_json  TEXT NOT NULL
) STRICT;
