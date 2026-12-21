-- Stopping an app (ADR-0016). 1 when the owner stopped the app on purpose:
-- it is then not probed and raises no "app down" alert.

ALTER TABLE apps ADD COLUMN stopped INTEGER NOT NULL DEFAULT 0;
