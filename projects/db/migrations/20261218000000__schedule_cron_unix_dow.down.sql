UPDATE config_rows
SET json = json_set(json, '$.cron', orca_cron_dow_unix_to_legacy(json_extract(json, '$.cron')))
WHERE noun = 'schedule'
  AND json_valid(json)
  AND json_type(json, '$.cron') = 'text';

UPDATE config_rows
SET json = json_remove(json, '$.review')
WHERE noun = 'schedule'
  AND json_valid(json);
