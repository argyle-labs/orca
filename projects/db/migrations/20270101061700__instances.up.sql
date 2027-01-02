CREATE TABLE IF NOT EXISTS instances (
    id         TEXT PRIMARY KEY,
    plugin     TEXT NOT NULL,
    name       TEXT NOT NULL,
    config     TEXT NOT NULL,
    secrets    TEXT NOT NULL,
    enabled    INTEGER NOT NULL,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);
CREATE UNIQUE INDEX IF NOT EXISTS instances_plugin_name ON instances (plugin, name);
