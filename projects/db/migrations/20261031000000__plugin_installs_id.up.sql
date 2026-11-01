-- Promotes the passenger `uuidv7` column to `id TEXT NOT NULL UNIQUE`. SQLite
-- can't add NOT NULL to an existing column, so rebuild the table. Blank ids are
-- minted here; new rows get their id from `plugin_installs::upsert`.
PRAGMA foreign_keys=OFF;

DROP TRIGGER IF EXISTS plugin_installs_uuidv7_autofill;
DROP INDEX IF EXISTS idx_plugin_installs_uuidv7;

CREATE TABLE plugin_installs_new (
    id                TEXT NOT NULL UNIQUE,
    system_id         TEXT NOT NULL,
    plugin_id         TEXT NOT NULL,
    channel           TEXT NOT NULL DEFAULT 'latest'
                      CHECK (channel IN ('latest','latest-rc','locked')),
    locked_version    TEXT,
    desired_version   TEXT,
    installed_version TEXT,
    installed_at      TEXT,
    updated_at        TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now')),
    PRIMARY KEY (system_id, plugin_id),
    CHECK (channel != 'locked' OR locked_version IS NOT NULL)
);

INSERT INTO plugin_installs_new
    SELECT CASE WHEN uuidv7 IS NULL OR uuidv7 = '' THEN uuidv7() ELSE uuidv7 END,
           system_id, plugin_id, channel, locked_version, desired_version,
           installed_version, installed_at, updated_at
    FROM plugin_installs;

DROP TABLE plugin_installs;
ALTER TABLE plugin_installs_new RENAME TO plugin_installs;

CREATE INDEX IF NOT EXISTS idx_plugin_installs_plugin ON plugin_installs(plugin_id);

PRAGMA foreign_keys=ON;
