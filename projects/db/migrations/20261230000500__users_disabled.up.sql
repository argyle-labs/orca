-- orca:tolerate-existing
ALTER TABLE users ADD COLUMN disabled INTEGER NOT NULL DEFAULT 0;
