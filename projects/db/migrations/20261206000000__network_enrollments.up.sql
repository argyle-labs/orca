-- Replicated with last-write-wins on updated_at; see network_enrollments.rs.
-- Revoked rows stay as inactive tombstones so a peer cannot resurrect them.
CREATE TABLE IF NOT EXISTS network_enrollments (
    id                  TEXT PRIMARY KEY,
    user_provider       TEXT NOT NULL UNIQUE,
    user_id             TEXT NOT NULL,
    provider            TEXT NOT NULL,
    login               TEXT,
    enrollment_ref      TEXT,
    grants              TEXT NOT NULL DEFAULT '[]',
    allow_control_plane INTEGER NOT NULL DEFAULT 0,
    active              INTEGER NOT NULL DEFAULT 1,
    updated_at          TEXT NOT NULL
);
