CREATE TABLE IF NOT EXISTS plugin_credentials (
    plugin_id  TEXT NOT NULL,
    key        TEXT NOT NULL,
    value      TEXT NOT NULL,
    synced_at  TEXT,
    updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now')),
    uuidv7     TEXT,
    PRIMARY KEY (plugin_id, key)
);
CREATE UNIQUE INDEX IF NOT EXISTS idx_plugin_credentials_uuidv7 ON plugin_credentials(uuidv7);
INSERT INTO plugin_credentials (plugin_id, key, value, synced_at, updated_at)
SELECT substr(s.name, 1, instr(s.name, '.credentials.') - 1),
       substr(s.name, instr(s.name, '.credentials.') + length('.credentials.')),
       v.value, synced.value, s.updated_at
FROM secrets s
JOIN settings v ON v.key = 'secrets.' || s.name
LEFT JOIN settings synced ON synced.key = 'secrets.' || s.name || '#synced'
WHERE s.backend = 'inline' AND instr(s.name, '.credentials.') > 1
ON CONFLICT(plugin_id, key) DO NOTHING;
