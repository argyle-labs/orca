CREATE TABLE IF NOT EXISTS mesh_revocations (
    id            TEXT PRIMARY KEY,
    serial        TEXT,
    subject       TEXT,
    identity_fp   TEXT,
    issued_before INTEGER NOT NULL,
    expires_at    INTEGER NOT NULL,
    signer_id     TEXT NOT NULL,
    ca_fp         TEXT NOT NULL,
    revoked_at    TEXT NOT NULL,
    signature     TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS mesh_reenroll_challenges (
    nonce      TEXT PRIMARY KEY,
    system_id  TEXT NOT NULL UNIQUE,
    expires_at INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS mesh_reenrollments (
    id        INTEGER PRIMARY KEY AUTOINCREMENT,
    system_id TEXT NOT NULL,
    key_fp    TEXT NOT NULL,
    at        INTEGER NOT NULL
);
