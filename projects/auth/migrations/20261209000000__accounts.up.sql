CREATE TABLE IF NOT EXISTS accounts (
    id          TEXT PRIMARY KEY CHECK (length(id) = 36 AND id GLOB '[0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f]-[0-9a-f][0-9a-f][0-9a-f][0-9a-f]-[0-9a-f][0-9a-f][0-9a-f][0-9a-f]-[0-9a-f][0-9a-f][0-9a-f][0-9a-f]-[0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f]'),
    unit_id     TEXT NOT NULL CHECK (length(unit_id) = 36 AND unit_id GLOB '[0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f]-[0-9a-f][0-9a-f][0-9a-f][0-9a-f]-[0-9a-f][0-9a-f][0-9a-f][0-9a-f]-[0-9a-f][0-9a-f][0-9a-f][0-9a-f]-[0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f]'),
    name        TEXT NOT NULL CHECK (name <> ''),
    kind        TEXT NOT NULL CHECK (kind IN ('os_user', 'app_user', 'api_key', 'service_token', 'ssh_key')),
    provider    TEXT NOT NULL CHECK (provider <> ''),
    roles       TEXT NOT NULL DEFAULT '[]',
    secret_ref  TEXT NOT NULL UNIQUE CHECK (secret_ref <> ''),
    managed     INTEGER NOT NULL DEFAULT 0,
    enabled     INTEGER NOT NULL DEFAULT 1,
    state       TEXT NOT NULL CHECK (state IN ('pending', 'active')),
    tags        TEXT NOT NULL DEFAULT '[]',
    created_at  INTEGER NOT NULL,
    updated_at  INTEGER NOT NULL,
    UNIQUE (unit_id, name)
);
CREATE INDEX IF NOT EXISTS idx_accounts_unit ON accounts(unit_id);

CREATE TABLE IF NOT EXISTS account_holders (
    account_id        TEXT NOT NULL REFERENCES accounts(id) ON DELETE RESTRICT,
    consumer_unit_id  TEXT NOT NULL CHECK (length(consumer_unit_id) = 36 AND consumer_unit_id GLOB '[0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f]-[0-9a-f][0-9a-f][0-9a-f][0-9a-f]-[0-9a-f][0-9a-f][0-9a-f][0-9a-f]-[0-9a-f][0-9a-f][0-9a-f][0-9a-f]-[0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f]'),
    provider          TEXT NOT NULL CHECK (provider <> ''),
    setting           TEXT NOT NULL CHECK (setting <> ''),
    created_at        INTEGER NOT NULL,
    PRIMARY KEY (account_id, consumer_unit_id, setting)
);

CREATE TABLE IF NOT EXISTS account_rotations (
    id          TEXT PRIMARY KEY CHECK (length(id) = 36 AND id GLOB '[0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f]-[0-9a-f][0-9a-f][0-9a-f][0-9a-f]-[0-9a-f][0-9a-f][0-9a-f][0-9a-f]-[0-9a-f][0-9a-f][0-9a-f][0-9a-f]-[0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f]'),
    account_id  TEXT NOT NULL,
    secret_ref  TEXT NOT NULL,
    step        TEXT NOT NULL CHECK (step IN ('started', 'stored', 'applied', 'verified', 'rolling_back', 'done')),
    status      TEXT NOT NULL CHECK (status IN ('running', 'rotated', 'failed', 'rolled_back', 'rollback_incomplete', 'recovered')),
    error       TEXT,
    started_at  INTEGER NOT NULL,
    updated_at  INTEGER NOT NULL
);
CREATE UNIQUE INDEX IF NOT EXISTS idx_account_rotations_running_account
    ON account_rotations(account_id) WHERE status = 'running';
CREATE UNIQUE INDEX IF NOT EXISTS idx_account_rotations_running_secret
    ON account_rotations(secret_ref) WHERE status = 'running';
