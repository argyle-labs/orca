CREATE TABLE IF NOT EXISTS user_totp_steps (
    user_id      TEXT PRIMARY KEY,
    last_step_at INTEGER NOT NULL
);
INSERT INTO user_totp_steps (user_id, last_step_at)
    SELECT substr(key, 21), CAST(value AS INTEGER) * 30000
    FROM settings
    WHERE key LIKE 'auth.totp_last_step.%' AND CAST(value AS INTEGER) > 0
    ON CONFLICT(user_id) DO UPDATE SET
        last_step_at = MAX(user_totp_steps.last_step_at, excluded.last_step_at);
DELETE FROM settings WHERE key LIKE 'auth.totp_last_step.%';
DROP TRIGGER IF EXISTS users_cascade_credentials;
CREATE TRIGGER IF NOT EXISTS users_cascade_credentials
AFTER DELETE ON users
BEGIN
    DELETE FROM user_passkeys WHERE user_id = OLD.id;
    DELETE FROM user_two_factor WHERE user_id = OLD.id;
    DELETE FROM user_totp_steps WHERE user_id = OLD.id;
    DELETE FROM settings WHERE key IN (
        'secrets.auth.totp.' || OLD.id,
        'secrets.auth.totp.' || OLD.id || '#previous',
        'secrets.auth.totp.' || OLD.id || '#restore',
        'secrets.auth.totp_pending.' || OLD.id,
        'secrets.auth.totp_pending.' || OLD.id || '#previous',
        'secrets.auth.totp_pending.' || OLD.id || '#restore'
    );
END;
