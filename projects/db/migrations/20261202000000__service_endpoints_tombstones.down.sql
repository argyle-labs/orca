DELETE FROM service_endpoints WHERE deleted_at IS NOT NULL;
ALTER TABLE service_endpoints DROP COLUMN deleted_at;
