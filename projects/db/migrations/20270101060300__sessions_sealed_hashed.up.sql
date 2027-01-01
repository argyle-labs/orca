-- orca:tolerate-existing
ALTER TABLE sessions ADD COLUMN sealed_by TEXT NOT NULL DEFAULT '';
ALTER TABLE sessions ADD COLUMN sealed_at TEXT NOT NULL DEFAULT '';
ALTER TABLE sessions ADD COLUMN seal TEXT NOT NULL DEFAULT '';
ALTER TABLE sessions ADD COLUMN id_hashed INTEGER NOT NULL DEFAULT 0;
UPDATE sessions SET id = sha256_hex(id), id_hashed = 1 WHERE id_hashed = 0;
