UPDATE config_rows
SET json = json_set(json, '$.review', 'day-of-month and day-of-week are both restricted: this used to fire only when both matched and now fires when either matches')
WHERE noun = 'schedule'
  AND json_valid(json)
  AND json_type(json, '$.cron') = 'text'
  AND orca_cron_restricts_dom_and_dow(json_extract(json, '$.cron'));

UPDATE config_rows
SET json = json_set(json, '$.cron', orca_cron_dow_legacy_to_unix(json_extract(json, '$.cron')))
WHERE noun = 'schedule'
  AND json_valid(json)
  AND json_type(json, '$.cron') = 'text';
