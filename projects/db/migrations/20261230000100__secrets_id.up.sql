-- orca:tolerate-existing
ALTER TABLE secrets ADD COLUMN id TEXT;
UPDATE secrets SET id = uuidv7() WHERE id IS NULL;
CREATE UNIQUE INDEX IF NOT EXISTS secrets_id ON secrets(id);
