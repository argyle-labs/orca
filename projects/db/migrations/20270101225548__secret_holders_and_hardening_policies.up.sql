CREATE TABLE container_hardening_policies (
    scope TEXT PRIMARY KEY,
    policy TEXT NOT NULL,
    updated_at TEXT NOT NULL
);
CREATE TABLE secret_holder_attestations (
    system_id TEXT PRIMARY KEY,
    isolated INTEGER NOT NULL,
    detail TEXT NOT NULL,
    audited_at TEXT NOT NULL
);
CREATE INDEX secret_holder_attestations_isolated ON secret_holder_attestations(isolated);
CREATE TABLE secret_holders (
    id TEXT PRIMARY KEY,
    vault TEXT NOT NULL,
    backend TEXT NOT NULL,
    system_id TEXT NOT NULL,
    declared_at TEXT NOT NULL
);
CREATE INDEX secret_holders_vault ON secret_holders(vault);
CREATE TABLE secret_ref_index (
    name TEXT PRIMARY KEY,
    backend TEXT NOT NULL,
    ref_path TEXT NOT NULL,
    description TEXT
);
