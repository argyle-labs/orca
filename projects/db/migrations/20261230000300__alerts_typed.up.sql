-- orca:tolerate-existing
CREATE TABLE IF NOT EXISTS dismissable_notifications (
    key         TEXT PRIMARY KEY,
    source      TEXT NOT NULL,
    source_ref  TEXT,
    severity    TEXT NOT NULL,
    actionable  INTEGER NOT NULL DEFAULT 0,
    fix         TEXT,
    title       TEXT NOT NULL,
    body        TEXT,
    audience    TEXT NOT NULL,
    state       TEXT NOT NULL DEFAULT 'active',
    user_id     TEXT,
    created_at  INTEGER NOT NULL,
    updated_at  INTEGER NOT NULL
);
ALTER TABLE dismissable_notifications ADD COLUMN id TEXT;
UPDATE dismissable_notifications SET id = uuidv7() WHERE id IS NULL;
CREATE UNIQUE INDEX IF NOT EXISTS dismissable_notifications_id ON dismissable_notifications(id);
UPDATE dismissable_notifications
   SET created_at = strftime('%Y-%m-%dT%H:%M:%SZ', created_at / 1000, 'unixepoch')
 WHERE typeof(created_at) = 'integer';
UPDATE dismissable_notifications
   SET updated_at = strftime('%Y-%m-%dT%H:%M:%SZ', updated_at / 1000, 'unixepoch')
 WHERE typeof(updated_at) = 'integer';
UPDATE dismissable_notifications SET fix = json_remove(fix, '$.unit')
 WHERE fix IS NOT NULL AND json_type(fix, '$.unit') = 'text';
UPDATE dismissable_notifications SET fix = json_remove(fix, '$.url')
 WHERE fix IS NOT NULL AND json_type(fix, '$.url') = 'text'
   AND json_extract(fix, '$.url') NOT LIKE 'http://%'
   AND json_extract(fix, '$.url') NOT LIKE 'https://%';
UPDATE dismissable_notifications SET user_id = NULL
 WHERE user_id IS NOT NULL AND length(user_id) != 36;
