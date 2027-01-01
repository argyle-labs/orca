CREATE TABLE IF NOT EXISTS bootstrap_token (
    id         INTEGER PRIMARY KEY CHECK (id = 1),
    token_hash TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    used_at    INTEGER
);
