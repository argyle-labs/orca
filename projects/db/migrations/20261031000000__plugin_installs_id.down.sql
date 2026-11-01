-- Restores the nullable passenger `uuidv7` column with its unique index and
-- autofill trigger.
PRAGMA foreign_keys=OFF;

CREATE TABLE plugin_installs_new (
    system_id         TEXT NOT NULL,
    plugin_id         TEXT NOT NULL,
    channel           TEXT NOT NULL DEFAULT 'latest'
                      CHECK (channel IN ('latest','latest-rc','locked')),
    locked_version    TEXT,
    desired_version   TEXT,
    installed_version TEXT,
    installed_at      TEXT,
    updated_at        TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now')),
    uuidv7            TEXT,
    PRIMARY KEY (system_id, plugin_id),
    CHECK (channel != 'locked' OR locked_version IS NOT NULL)
);

INSERT INTO plugin_installs_new
    SELECT system_id, plugin_id, channel, locked_version, desired_version,
           installed_version, installed_at, updated_at, id
    FROM plugin_installs;

DROP TABLE plugin_installs;
ALTER TABLE plugin_installs_new RENAME TO plugin_installs;

CREATE INDEX IF NOT EXISTS idx_plugin_installs_plugin ON plugin_installs(plugin_id);
CREATE UNIQUE INDEX IF NOT EXISTS idx_plugin_installs_uuidv7 ON plugin_installs(uuidv7);
CREATE TRIGGER IF NOT EXISTS plugin_installs_uuidv7_autofill
AFTER INSERT ON plugin_installs
WHEN NEW.uuidv7 IS NULL
BEGIN
    UPDATE plugin_installs SET uuidv7 = uuidv7() WHERE rowid = NEW.rowid;
END;

PRAGMA foreign_keys=ON;
