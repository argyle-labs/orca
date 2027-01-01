CREATE TABLE IF NOT EXISTS user_totp_steps (
    user_id      TEXT PRIMARY KEY,
    last_step_at INTEGER NOT NULL
);
DELETE FROM settings WHERE key LIKE 'auth.totp_last_step.%';
