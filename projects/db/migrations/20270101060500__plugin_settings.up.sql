CREATE TABLE IF NOT EXISTS plugin_settings (
    plugin_id  TEXT PRIMARY KEY,
    schema     TEXT NOT NULL,
    value      TEXT NOT NULL,
    updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now'))
);
