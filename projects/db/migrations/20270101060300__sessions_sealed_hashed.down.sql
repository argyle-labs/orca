DELETE FROM sessions;
ALTER TABLE sessions DROP COLUMN sealed_by;
ALTER TABLE sessions DROP COLUMN sealed_at;
ALTER TABLE sessions DROP COLUMN seal;
ALTER TABLE sessions DROP COLUMN id_hashed;
