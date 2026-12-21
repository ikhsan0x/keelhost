-- Rollback (ADR-0015). A deployment records exactly what ran, so it can run
-- again after the app's source or port has changed: the image with its
-- digest, the port the container listened on, and, for a rollback, the
-- deployment it repeats.

ALTER TABLE deployments ADD COLUMN image TEXT;
ALTER TABLE deployments ADD COLUMN container_port INTEGER;
ALTER TABLE deployments ADD COLUMN rollback_of INTEGER;

-- Until now neither the source nor the port of an app could change, so the
-- app row still says what its earlier deployments ran.
UPDATE deployments SET
    container_port = (SELECT internal_port FROM apps WHERE slug = app_slug),
    image = CASE
        WHEN source_commit IS NOT NULL
            THEN 'keelhost.invalid/' || app_slug || '@' || image_digest
        ELSE (
            SELECT CASE
                WHEN instr(json_extract(source_json, '$.reference'), '@') > 0
                    THEN json_extract(source_json, '$.reference')
                ELSE json_extract(source_json, '$.reference') || '@' || image_digest
            END FROM apps WHERE slug = app_slug)
    END
WHERE image_digest IS NOT NULL;
