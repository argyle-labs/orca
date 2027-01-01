DROP TRIGGER IF EXISTS credential_generation_session_revoke;
ALTER TABLE sessions RENAME COLUMN can_mutate TO flags;
ALTER TABLE sessions DROP COLUMN client_verified;
ALTER TABLE sessions DROP COLUMN insecure;
CREATE TRIGGER IF NOT EXISTS credential_generation_session_revoke
    AFTER UPDATE OF revoked_at, user_id, flags ON sessions BEGIN
        UPDATE credential_generation SET generation = generation + 1 WHERE id = 1;
    END;
