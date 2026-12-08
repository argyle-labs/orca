-- The networks users can be shared onto; replicated, retired rather than deleted.
CREATE TABLE IF NOT EXISTS access_networks (
    id         TEXT PRIMARY KEY,
    name       TEXT NOT NULL UNIQUE,
    provider   TEXT NOT NULL,
    settings   TEXT NOT NULL DEFAULT '{}',
    active     INTEGER NOT NULL DEFAULT 1,
    updated_at TEXT NOT NULL
);

-- Replicated with last-write-wins on updated_at; see network_enrollments.rs.
-- Revoked rows stay as inactive tombstones so a peer cannot resurrect them.
CREATE TABLE IF NOT EXISTS network_enrollments (
    id             TEXT PRIMARY KEY,
    user_network   TEXT NOT NULL UNIQUE,
    user_id        TEXT NOT NULL,
    network_id     TEXT NOT NULL,
    owner_member   TEXT NOT NULL,
    login          TEXT,
    enrollment_ref TEXT,
    invited_at     TEXT,
    active         INTEGER NOT NULL DEFAULT 1,
    updated_at     TEXT NOT NULL
);

-- Local only, held by the owning member: what the user was granted. Never
-- replicated, so no peer can widen a grant.
CREATE TABLE IF NOT EXISTS network_enrollment_grants (
    user_network        TEXT PRIMARY KEY,
    grants              TEXT NOT NULL DEFAULT '[]',
    allow_control_plane INTEGER NOT NULL DEFAULT 0
);
