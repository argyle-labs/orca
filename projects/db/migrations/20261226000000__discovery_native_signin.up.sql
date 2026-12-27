ALTER TABLE sessions ADD COLUMN client TEXT CHECK (client IS NULL OR client <> '');
ALTER TABLE sessions ADD COLUMN client_verified INTEGER NOT NULL DEFAULT 0;
ALTER TABLE sessions ADD COLUMN insecure INTEGER NOT NULL DEFAULT 0;
ALTER TABLE mesh_discovery ADD COLUMN mesh_id TEXT;
ALTER TABLE mesh_discovery ADD COLUMN mesh_fp TEXT;
ALTER TABLE mesh_discovery ADD COLUMN mesh_name TEXT;
ALTER TABLE mesh_discovery ADD COLUMN api TEXT;
ALTER TABLE mesh_discovery ADD COLUMN tls_fp TEXT;
ALTER TABLE mesh_discovery ADD COLUMN verified_at INTEGER;
CREATE TABLE foreign_meshes (
    id            TEXT PRIMARY KEY,
    mesh_id       TEXT NOT NULL,
    mesh_fp       TEXT NOT NULL,
    mesh_name     TEXT,
    verified      INTEGER NOT NULL DEFAULT 0,
    first_seen_at INTEGER NOT NULL,
    last_seen_at  INTEGER NOT NULL,
    UNIQUE (mesh_id, mesh_fp)
);
