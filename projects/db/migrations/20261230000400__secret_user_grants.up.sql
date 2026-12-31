CREATE TABLE IF NOT EXISTS secret_user_grants (
    user_id     TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    secret_name TEXT NOT NULL,
    granted_by  TEXT NOT NULL,
    created_at  TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now')),
    PRIMARY KEY (user_id, secret_name)
);
