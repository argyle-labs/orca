-- The system that created the row; only it may change url/protocol/instance/tags/deleted_at over the mesh.
ALTER TABLE service_endpoints ADD COLUMN origin_system_id TEXT NOT NULL DEFAULT '';
