-- orca:tolerate-existing
CREATE TABLE device_claims (
    id TEXT PRIMARY KEY,
    user_id TEXT NOT NULL
);
CREATE TABLE device_ids (
    identity TEXT PRIMARY KEY,
    id TEXT NOT NULL
);
