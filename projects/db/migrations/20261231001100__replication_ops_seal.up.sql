-- orca:tolerate-existing
ALTER TABLE replication_ops ADD COLUMN sealed_by TEXT NOT NULL DEFAULT '';
ALTER TABLE replication_ops ADD COLUMN seal TEXT NOT NULL DEFAULT '';
