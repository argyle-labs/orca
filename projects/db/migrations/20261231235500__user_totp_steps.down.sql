DROP TRIGGER IF EXISTS users_cascade_credentials;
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
DROP TABLE IF EXISTS user_totp_steps;
