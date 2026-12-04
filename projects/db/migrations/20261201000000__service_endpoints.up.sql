-- Replicated with last-write-wins on updated_at; see service_endpoints.rs.
CREATE TABLE IF NOT EXISTS service_endpoints (
    id          TEXT PRIMARY KEY,
    instance_id TEXT NOT NULL,
    url         TEXT NOT NULL,
    protocol    TEXT NOT NULL,
    tags        TEXT NOT NULL DEFAULT '[]',
    label       TEXT,
    updated_at  INTEGER NOT NULL,
    -- The system that created the row; only it may change where the row points over the mesh.
    origin_system_id TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_service_endpoints_instance ON service_endpoints(instance_id);
