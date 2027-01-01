ALTER TABLE users ADD COLUMN user_handle BLOB;
UPDATE users SET user_handle = randomblob(32) WHERE user_handle IS NULL;
CREATE UNIQUE INDEX IF NOT EXISTS users_user_handle ON users (user_handle);

CREATE TRIGGER IF NOT EXISTS users_user_handle_autofill
AFTER INSERT ON users
WHEN NEW.user_handle IS NULL
BEGIN
    UPDATE users SET user_handle = randomblob(32) WHERE id = NEW.id;
END;

CREATE TRIGGER IF NOT EXISTS users_cascade_credentials
AFTER DELETE ON users
BEGIN
    DELETE FROM user_passkeys WHERE user_id = OLD.id;
    DELETE FROM user_two_factor WHERE user_id = OLD.id;
    DELETE FROM settings WHERE key IN (
        'secrets.auth.totp.' || OLD.id,
        'secrets.auth.totp.' || OLD.id || '#previous',
        'secrets.auth.totp.' || OLD.id || '#restore',
        'secrets.auth.totp_pending.' || OLD.id,
        'secrets.auth.totp_pending.' || OLD.id || '#previous',
        'secrets.auth.totp_pending.' || OLD.id || '#restore',
        'auth.totp_last_step.' || OLD.id
    );
END;
