CREATE TABLE IF NOT EXISTS scenes (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    area_id TEXT NOT NULL,
    brightness INTEGER NOT NULL DEFAULT 100,
    color_temp INTEGER,
    active INTEGER NOT NULL DEFAULT 0,
    created_at TEXT NOT NULL
);
CREATE UNIQUE INDEX IF NOT EXISTS scenes_name ON scenes(name);
CREATE INDEX IF NOT EXISTS scenes_area_id ON scenes(area_id);
