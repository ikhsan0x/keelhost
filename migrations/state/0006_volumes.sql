-- Phase 2: one persistent volume per app (ADR-0012). The mount path in the
-- container and the size in MiB, as JSON; NULL when the app has none. The
-- volume itself lives on the host and outlives the app row.

ALTER TABLE apps ADD COLUMN volume_json TEXT;
