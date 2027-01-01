CREATE TABLE IF NOT EXISTS applied_tokens (
    kind TEXT NOT NULL,
    token TEXT NOT NULL,
    applied_at INTEGER NOT NULL,
    PRIMARY KEY (kind, token)
);
