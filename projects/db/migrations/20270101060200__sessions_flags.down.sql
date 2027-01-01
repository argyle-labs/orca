DROP TRIGGER IF EXISTS credential_generation_session_revoke;
ALTER TABLE sessions RENAME COLUMN flags TO can_mutate;
ALTER TABLE sessions ADD COLUMN client_verified INTEGER NOT NULL DEFAULT 0;
ALTER TABLE sessions ADD COLUMN insecure INTEGER NOT NULL DEFAULT 0;
CREATE TRIGGER IF NOT EXISTS credential_generation_session_revoke
    AFTER UPDATE OF revoked_at, user_id, can_mutate ON sessions BEGIN
        UPDATE credential_generation SET generation = generation + 1 WHERE id = 1;
    END;
