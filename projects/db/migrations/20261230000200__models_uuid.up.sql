-- orca:tolerate-existing
ALTER TABLE models ADD COLUMN uuid TEXT;
UPDATE models SET uuid = uuidv7() WHERE uuid IS NULL;
CREATE UNIQUE INDEX IF NOT EXISTS models_uuid ON models(uuid);
