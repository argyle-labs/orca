-- orca:tolerate-existing
-- A delete sets deleted_at and bumps updated_at so it replicates by LWW.
ALTER TABLE service_endpoints ADD COLUMN deleted_at INTEGER;
