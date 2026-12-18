CREATE TABLE IF NOT EXISTS credential_generation (
    id          INTEGER PRIMARY KEY CHECK (id = 1),
    generation  INTEGER NOT NULL
);
INSERT OR IGNORE INTO credential_generation (id, generation) VALUES (1, 0);

CREATE TRIGGER IF NOT EXISTS credential_generation_session_revoke
    AFTER UPDATE OF revoked_at ON sessions BEGIN
        UPDATE credential_generation SET generation = generation + 1 WHERE id = 1;
    END;
CREATE TRIGGER IF NOT EXISTS credential_generation_session_delete
    AFTER DELETE ON sessions BEGIN
        UPDATE credential_generation SET generation = generation + 1 WHERE id = 1;
    END;
CREATE TRIGGER IF NOT EXISTS credential_generation_token_update
    AFTER UPDATE OF role, can_mutate, expires_at ON api_tokens BEGIN
        UPDATE credential_generation SET generation = generation + 1 WHERE id = 1;
    END;
CREATE TRIGGER IF NOT EXISTS credential_generation_token_delete
    AFTER DELETE ON api_tokens BEGIN
        UPDATE credential_generation SET generation = generation + 1 WHERE id = 1;
    END;
CREATE TRIGGER IF NOT EXISTS credential_generation_user_update
    AFTER UPDATE OF role, password_hash ON users BEGIN
        UPDATE credential_generation SET generation = generation + 1 WHERE id = 1;
    END;
CREATE TRIGGER IF NOT EXISTS credential_generation_user_delete
    AFTER DELETE ON users BEGIN
        UPDATE credential_generation SET generation = generation + 1 WHERE id = 1;
    END;
