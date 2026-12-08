-- The networks users can be shared onto. Replicated from the member that
-- registered them (origin_member), which alone may change or retire one;
-- generation rises with each of its writes. Retired rather than deleted.
CREATE TABLE IF NOT EXISTS access_networks (
    id            TEXT PRIMARY KEY,
    name          TEXT NOT NULL UNIQUE,
    provider      TEXT NOT NULL,
    settings      TEXT NOT NULL DEFAULT '{}',
    origin_member TEXT NOT NULL,
    generation    INTEGER NOT NULL DEFAULT 1,
    active        INTEGER NOT NULL DEFAULT 1,
    updated_at    TEXT NOT NULL
);

-- Replicated from the owning member only, which alone writes a row; see
-- network_enrollments.rs. Revoked rows stay as tombstones; pending marks an
-- enrollment whose provider call has not finished.
CREATE TABLE IF NOT EXISTS network_enrollments (
    id             TEXT PRIMARY KEY,
    user_network   TEXT NOT NULL UNIQUE,
    user_id        TEXT NOT NULL,
    network_id     TEXT NOT NULL,
    owner_member   TEXT NOT NULL,
    origin_member  TEXT NOT NULL,
    generation     INTEGER NOT NULL DEFAULT 1,
    login          TEXT,
    enrollment_ref TEXT,
    invited_at     TEXT,
    pending        INTEGER NOT NULL DEFAULT 0,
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
