UPDATE dismissable_notifications
   SET created_at = CAST(strftime('%s', created_at) AS INTEGER) * 1000
 WHERE typeof(created_at) = 'text';
UPDATE dismissable_notifications
   SET updated_at = CAST(strftime('%s', updated_at) AS INTEGER) * 1000
 WHERE typeof(updated_at) = 'text';
DROP INDEX IF EXISTS dismissable_notifications_id;
ALTER TABLE dismissable_notifications DROP COLUMN id;
