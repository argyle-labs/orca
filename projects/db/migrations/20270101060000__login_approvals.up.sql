CREATE TABLE IF NOT EXISTS login_approvals (
    id         TEXT PRIMARY KEY,
    client     TEXT NOT NULL,
    state      TEXT NOT NULL,
    user_id    TEXT REFERENCES users(id) ON DELETE CASCADE,
    session_id TEXT,
    created_at TEXT NOT NULL,
    expires_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS login_approvals_expiry ON login_approvals (expires_at);
