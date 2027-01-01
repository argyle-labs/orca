-- orca:tolerate-existing
ALTER TABLE sessions ADD COLUMN sealed_by TEXT NOT NULL DEFAULT '';
ALTER TABLE sessions ADD COLUMN sealed_at TEXT NOT NULL DEFAULT '';
ALTER TABLE sessions ADD COLUMN seal TEXT NOT NULL DEFAULT '';
UPDATE sessions SET id = sha256_hex(id) WHERE length(id) <> 64;
