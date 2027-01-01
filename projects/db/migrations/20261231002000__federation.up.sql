CREATE TABLE IF NOT EXISTS federation_links (
    id         TEXT PRIMARY KEY,
    local_mesh TEXT NOT NULL,
    anchor     TEXT NOT NULL,
    created_at TEXT NOT NULL,
    revoked_at TEXT,
    updated_at TEXT NOT NULL,
    sealed_by  TEXT NOT NULL,
    sealed_at  TEXT NOT NULL,
    seal       TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS federation_grants (
    id         TEXT PRIMARY KEY,
    link_id    TEXT NOT NULL,
    inbound      INTEGER NOT NULL,
    signed_grant TEXT NOT NULL,
    revoked_at TEXT,
    updated_at TEXT NOT NULL,
    sealed_by  TEXT NOT NULL,
    sealed_at  TEXT NOT NULL,
    seal       TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS federation_grants_link ON federation_grants (link_id, inbound);
