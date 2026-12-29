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
