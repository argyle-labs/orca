ALTER TABLE service_endpoints ADD COLUMN updated_at INTEGER NOT NULL DEFAULT 0;
ALTER TABLE service_endpoints ADD COLUMN deleted_at INTEGER;
