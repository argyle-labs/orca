-- orca:irreversible
CREATE TABLE user_recovery_codes__rebuild (
    id TEXT PRIMARY KEY,
    user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    code_hash TEXT NOT NULL,
    created_at TEXT NOT NULL
);
INSERT INTO user_recovery_codes__rebuild (id, user_id, code_hash, created_at) SELECT id, user_id, code_hash, created_at FROM user_recovery_codes;
DROP TABLE user_recovery_codes;
ALTER TABLE user_recovery_codes__rebuild RENAME TO user_recovery_codes;
CREATE INDEX user_recovery_codes_user ON user_recovery_codes(user_id);
