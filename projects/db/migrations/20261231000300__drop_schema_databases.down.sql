CREATE TABLE IF NOT EXISTS schema_databases (
    name         TEXT PRIMARY KEY,
    host         TEXT,
    port         INTEGER,
    user         TEXT NOT NULL DEFAULT '',
    password     TEXT NOT NULL DEFAULT '',
    database     TEXT NOT NULL DEFAULT '',
    container    TEXT,
    domains_file TEXT,
    driver       TEXT NOT NULL DEFAULT 'mysql',
    enabled      INTEGER NOT NULL DEFAULT 1,
    created_at   TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now')),
    uuidv7       TEXT,
    tls          TEXT
);
CREATE UNIQUE INDEX IF NOT EXISTS idx_schema_databases_uuidv7 ON schema_databases(uuidv7);
CREATE TRIGGER IF NOT EXISTS schema_databases_uuidv7_autofill
AFTER INSERT ON schema_databases
WHEN NEW.uuidv7 IS NULL
BEGIN
    UPDATE schema_databases SET uuidv7 = uuidv7() WHERE rowid = NEW.rowid;
END;
