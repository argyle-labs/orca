CREATE TABLE IF NOT EXISTS rollout_policy (
    id INTEGER PRIMARY KEY,
    source TEXT NOT NULL,
    revision TEXT NOT NULL,
    origin TEXT NOT NULL,
    applied_at TEXT NOT NULL,
    applied_by_user_id TEXT NOT NULL,
    applied_by_username TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS rollout_releases (
    artifact TEXT NOT NULL,
    channel TEXT NOT NULL,
    latest TEXT,
    error TEXT,
    checked_at TEXT NOT NULL,
    PRIMARY KEY (artifact, channel)
);
CREATE TABLE IF NOT EXISTS rollout_plans (
    id TEXT PRIMARY KEY,
    artifact TEXT NOT NULL,
    channel TEXT NOT NULL,
    version TEXT NOT NULL,
    state TEXT NOT NULL,
    seq INTEGER NOT NULL,
    created_at TEXT NOT NULL,
    policy_revision TEXT NOT NULL,
    plan TEXT NOT NULL
);
CREATE UNIQUE INDEX IF NOT EXISTS rollout_plans_release ON rollout_plans (artifact, channel, version, policy_revision);
CREATE INDEX IF NOT EXISTS rollout_plans_state ON rollout_plans (state, created_at);
CREATE TABLE IF NOT EXISTS rollout_release_checks (
    artifact TEXT NOT NULL,
    version TEXT NOT NULL,
    rejected INTEGER NOT NULL,
    reason TEXT NOT NULL,
    attempts INTEGER NOT NULL,
    retry_after INTEGER NOT NULL,
    PRIMARY KEY (artifact, version)
);
CREATE TABLE IF NOT EXISTS rollout_notices (
    key TEXT PRIMARY KEY,
    message TEXT NOT NULL,
    at INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS rollout_audit (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    plan_id TEXT NOT NULL,
    at TEXT NOT NULL,
    entry TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS rollout_audit_plan ON rollout_audit (plan_id, id);
