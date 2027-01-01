CREATE TABLE IF NOT EXISTS passkey_verified_counts (
    passkey_id TEXT PRIMARY KEY,
    sign_count INTEGER NOT NULL
);
