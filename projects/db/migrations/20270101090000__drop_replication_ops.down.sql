CREATE TABLE IF NOT EXISTS replication_ops (
    op_id        TEXT PRIMARY KEY,
    entity       TEXT NOT NULL,
    key_col      TEXT NOT NULL,
    key_val      TEXT NOT NULL,
    op           TEXT NOT NULL,
    origin       TEXT NOT NULL,
    stamp_ms     INTEGER NOT NULL,
    local_origin INTEGER NOT NULL DEFAULT 0,
    sealed_by    TEXT NOT NULL DEFAULT '',
    seal         TEXT NOT NULL DEFAULT '',
    UNIQUE (entity, key_val)
);
CREATE INDEX IF NOT EXISTS idx_replication_ops_pending
    ON replication_ops(op) WHERE op = 'delete';
