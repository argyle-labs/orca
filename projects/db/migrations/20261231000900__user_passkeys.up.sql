CREATE TABLE IF NOT EXISTS user_passkeys (
    id              TEXT PRIMARY KEY,
    user_id         TEXT NOT NULL,
    user_handle     TEXT NOT NULL,
    rp_id           TEXT NOT NULL,
    name            TEXT NOT NULL,
    public_key      TEXT NOT NULL,
    sign_count      INTEGER NOT NULL DEFAULT 0,
    backup          TEXT NOT NULL DEFAULT 'ineligible',
    suspect         INTEGER NOT NULL DEFAULT 0,
    version         INTEGER NOT NULL DEFAULT 0,
    aaguid          TEXT NOT NULL,
    created_at      TEXT NOT NULL,
    last_used_at    TEXT,
    updated_at      TEXT NOT NULL,
    sealed_by       TEXT NOT NULL,
    sealed_at       TEXT NOT NULL,
    seal            TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS user_passkeys_user ON user_passkeys (user_id);

CREATE TABLE IF NOT EXISTS webauthn_ceremonies (
    id         TEXT PRIMARY KEY,
    kind       TEXT NOT NULL,
    user_id    TEXT NOT NULL,
    challenge  TEXT NOT NULL,
    rp_id      TEXT NOT NULL,
    origins    TEXT NOT NULL,
    name       TEXT NOT NULL,
    expires_at INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS webauthn_ceremonies_expiry ON webauthn_ceremonies (expires_at);
