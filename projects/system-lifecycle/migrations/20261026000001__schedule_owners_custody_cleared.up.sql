-- orca:tolerate-existing
ALTER TABLE schedule_owners ADD COLUMN custody_cleared INTEGER NOT NULL DEFAULT 0;
