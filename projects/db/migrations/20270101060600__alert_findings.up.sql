-- orca:tolerate-existing
ALTER TABLE dismissable_notifications ADD COLUMN kind TEXT NOT NULL DEFAULT '';
ALTER TABLE dismissable_notifications ADD COLUMN subject TEXT NOT NULL DEFAULT '';
UPDATE dismissable_notifications SET subject = COALESCE(source_ref, '') WHERE subject = '';
UPDATE dismissable_notifications SET fix = NULL
 WHERE fix IS NOT NULL AND json_type(fix, '$.url') IS NULL AND json_type(fix, '$.remediation') IS NULL;
UPDATE dismissable_notifications
   SET fix = json_patch('{}', json_object('url', json_extract(fix, '$.url'),
                                          'remediation', json(json_extract(fix, '$.remediation'))))
 WHERE fix IS NOT NULL;
