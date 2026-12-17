-- Phase 2: apps built from Git. A deployment records the commit it was
-- built from and the tail of the build output (at most a few KB; the
-- helper caps it).

ALTER TABLE deployments ADD COLUMN source_commit TEXT;
ALTER TABLE deployments ADD COLUMN build_log TEXT;
