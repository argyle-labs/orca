DROP TRIGGER IF EXISTS credential_generation_session_access;
ALTER TABLE sessions DROP COLUMN access;
