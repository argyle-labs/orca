-- Local-only: an invite is redeemed on the node that issued it, so the tables
-- are never registered for replication.
CREATE TABLE IF NOT EXISTS invites (
    id              TEXT PRIMARY KEY,
    token_hash      TEXT NOT NULL UNIQUE,
    created_by      TEXT NOT NULL,
    created_by_name TEXT NOT NULL,
    note            TEXT,
    grants          TEXT NOT NULL,
    send_to_kind    TEXT CHECK (send_to_kind IN ('email', 'phone')),
    send_to         TEXT,
    device_access   TEXT,
    max_uses        INTEGER NOT NULL CHECK (max_uses >= 1),
    uses            INTEGER NOT NULL DEFAULT 0 CHECK (uses >= 0 AND uses <= max_uses),
    created_at      INTEGER NOT NULL,
    expires_at      INTEGER NOT NULL,
    revoked_at      INTEGER,
    CHECK ((send_to_kind IS NULL) = (send_to IS NULL))
);

CREATE TABLE IF NOT EXISTS invite_redemptions (
    invite_id   TEXT NOT NULL REFERENCES invites(id) ON DELETE CASCADE,
    user_id     TEXT NOT NULL,
    username    TEXT NOT NULL,
    redeemed_at INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_invite_redemptions_invite ON invite_redemptions(invite_id);

-- An inviter's open invites die with their account or any drop in rank, so an
-- invite never carries more than its creator still holds.
CREATE TRIGGER IF NOT EXISTS users_delete_revokes_invites
    AFTER DELETE ON users BEGIN
        UPDATE invites
           SET revoked_at = CAST(strftime('%s', 'now') AS INTEGER) * 1000
         WHERE created_by = old.id AND revoked_at IS NULL;
    END;

CREATE TRIGGER IF NOT EXISTS users_demotion_revokes_invites
    AFTER UPDATE OF role ON users
    WHEN (CASE new.role WHEN 'super-admin' THEN 4 WHEN 'admin' THEN 3
                        WHEN 'user' THEN 2 WHEN 'member' THEN 2
                        WHEN 'read-only' THEN 1 WHEN 'read' THEN 1 ELSE 0 END)
       < (CASE old.role WHEN 'super-admin' THEN 4 WHEN 'admin' THEN 3
                        WHEN 'user' THEN 2 WHEN 'member' THEN 2
                        WHEN 'read-only' THEN 1 WHEN 'read' THEN 1 ELSE 0 END)
    BEGIN
        UPDATE invites
           SET revoked_at = CAST(strftime('%s', 'now') AS INTEGER) * 1000
         WHERE created_by = old.id AND revoked_at IS NULL;
    END;
