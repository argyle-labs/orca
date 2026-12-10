-- Pending operator actions: the manual steps a blocked call needs, kept until
-- the operator completes or dismisses them. `running` marks the one
-- completion attempt in flight. `steps` is the ManualSteps JSON.
-- Timestamps are unix milliseconds.
CREATE TABLE IF NOT EXISTS action_items (
    id          TEXT PRIMARY KEY,
    dedup_key   TEXT NOT NULL,
    tool        TEXT NOT NULL,
    code        TEXT,
    detail      TEXT NOT NULL,
    steps       TEXT NOT NULL,
    principal   TEXT,
    role        TEXT,
    state       TEXT NOT NULL DEFAULT 'pending',
    outcome     TEXT,
    created_at  INTEGER NOT NULL,
    updated_at  INTEGER NOT NULL
);

CREATE UNIQUE INDEX IF NOT EXISTS idx_action_items_pending_dedup
    ON action_items (dedup_key) WHERE state IN ('pending', 'running');
