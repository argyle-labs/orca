-- Old security alerts are keyed `security:<unit uuid>:<scanner>:<id>:<package>`
-- with source `security:<scanner>`; rekey them as diagnostics findings.
UPDATE OR IGNORE dismissable_notifications
   SET key = 'diagnostics:security.' || substr(source, 10) || ':'
             || substr(substr(key, 48 + length(substr(source, 10))), 1,
                       instr(substr(key, 48 + length(substr(source, 10))), ':') - 1)
             || ':' || substr(key, 10, 36) || '/'
             || substr(substr(key, 48 + length(substr(source, 10))),
                       instr(substr(key, 48 + length(substr(source, 10))), ':') + 1),
       kind = substr(substr(key, 48 + length(substr(source, 10))), 1,
                     instr(substr(key, 48 + length(substr(source, 10))), ':') - 1),
       subject = substr(key, 10, 36) || '/'
             || substr(substr(key, 48 + length(substr(source, 10))),
                       instr(substr(key, 48 + length(substr(source, 10))), ':') + 1),
       source = 'diagnostics:security.' || substr(source, 10)
 WHERE key LIKE 'security:%' AND source LIKE 'security:%';
DELETE FROM dismissable_notifications WHERE key LIKE 'security:%';
