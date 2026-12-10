CREATE TABLE IF NOT EXISTS accounts (
    id          TEXT PRIMARY KEY CHECK (id <> ''),
    unit_id     TEXT CHECK (unit_id <> ''),
    name        TEXT NOT NULL CHECK (name <> ''),
    kind        TEXT NOT NULL,
    provider    TEXT NOT NULL CHECK (provider <> ''),
    roles       TEXT NOT NULL DEFAULT '[]',
    secret_ref  TEXT NOT NULL CHECK (secret_ref <> ''),
    managed     INTEGER NOT NULL DEFAULT 0,
    enabled     INTEGER NOT NULL DEFAULT 1,
    tags        TEXT NOT NULL DEFAULT '[]',
    created_at  INTEGER NOT NULL,
    updated_at  INTEGER NOT NULL,
    UNIQUE (unit_id, name)
);
CREATE INDEX IF NOT EXISTS idx_accounts_unit ON accounts(unit_id);
