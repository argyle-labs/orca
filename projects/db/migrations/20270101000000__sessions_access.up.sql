ALTER TABLE sessions ADD COLUMN access TEXT NOT NULL DEFAULT 'read_only' CHECK (access IN ('read_only', 'mutate'));
UPDATE sessions SET access = 'mutate' WHERE can_mutate = 1;
CREATE TRIGGER IF NOT EXISTS credential_generation_session_access
    AFTER UPDATE OF access ON sessions BEGIN
        UPDATE credential_generation SET generation = generation + 1 WHERE id = 1;
    END;
