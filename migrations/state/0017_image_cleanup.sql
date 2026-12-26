-- Cleaning up images (ADR-0031). Set once the image of a deployment has been
-- given up. A pulled one can still be fetched again for a rollback; one that
-- was built here is gone.

ALTER TABLE deployments ADD COLUMN image_cleaned INTEGER NOT NULL DEFAULT 0
    CHECK (image_cleaned IN (0, 1));
