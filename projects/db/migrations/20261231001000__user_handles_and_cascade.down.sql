DROP TRIGGER IF EXISTS users_cascade_credentials;
DROP TRIGGER IF EXISTS users_user_handle_autofill;
DROP INDEX IF EXISTS users_user_handle;
ALTER TABLE users DROP COLUMN user_handle;
