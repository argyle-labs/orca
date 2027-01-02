-- orca:tolerate-existing
ALTER TABLE user_passkeys ADD COLUMN version INTEGER NOT NULL DEFAULT 0;
