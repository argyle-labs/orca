-- Lets a token carry the super-admin tier and makes the mesh owner (the
-- first account created) a super-admin when no super-admin exists yet.
-- SQLite can't ALTER a CHECK constraint in place, so rebuild the table.
PRAGMA foreign_keys=OFF;

DROP TRIGGER IF EXISTS users_delete_revokes_credentials;
DROP TRIGGER IF EXISTS users_demotion_revokes_credentials;

CREATE TABLE api_tokens_new (
    id           TEXT PRIMARY KEY,
    name         TEXT NOT NULL UNIQUE,
    token_hash   TEXT NOT NULL UNIQUE,
    role         TEXT NOT NULL CHECK (role IN ('super-admin','admin','read')),
    created_at   TEXT NOT NULL,
    last_used_at TEXT,
    expires_at   TEXT,
    user_id      TEXT,
    can_mutate   INTEGER NOT NULL DEFAULT 0
);

INSERT INTO api_tokens_new
    SELECT id, name, token_hash, role, created_at, last_used_at, expires_at, user_id, can_mutate
    FROM api_tokens;

DROP TABLE api_tokens;
ALTER TABLE api_tokens_new RENAME TO api_tokens;
CREATE INDEX IF NOT EXISTS idx_api_tokens_hash ON api_tokens(token_hash);

-- DROP TABLE above also drops the triggers defined on api_tokens
-- (20261217000000), and the users triggers that name api_tokens are
-- dropped first so the rebuild can rename; recreate them all.
CREATE TRIGGER IF NOT EXISTS credential_generation_token_update
    AFTER UPDATE OF role, can_mutate, expires_at, user_id, token_hash ON api_tokens BEGIN
        UPDATE credential_generation SET generation = generation + 1 WHERE id = 1;
    END;
CREATE TRIGGER IF NOT EXISTS credential_generation_token_delete
    AFTER DELETE ON api_tokens BEGIN
        UPDATE credential_generation SET generation = generation + 1 WHERE id = 1;
    END;

CREATE TRIGGER IF NOT EXISTS users_delete_revokes_credentials
    BEFORE DELETE ON users BEGIN
        DELETE FROM api_tokens WHERE user_id = old.id;
        UPDATE sessions
           SET revoked_at = strftime('%Y-%m-%dT%H:%M:%SZ', 'now')
         WHERE user_id = old.id AND revoked_at IS NULL;
    END;

CREATE TRIGGER users_demotion_revokes_credentials
    AFTER UPDATE OF role ON users
    WHEN (CASE new.role WHEN 'super-admin' THEN 4 WHEN 'admin' THEN 3
                        WHEN 'user' THEN 2 WHEN 'member' THEN 2
                        WHEN 'read-only' THEN 1 WHEN 'read' THEN 1 ELSE 0 END)
       < (CASE old.role WHEN 'super-admin' THEN 4 WHEN 'admin' THEN 3
                        WHEN 'user' THEN 2 WHEN 'member' THEN 2
                        WHEN 'read-only' THEN 1 WHEN 'read' THEN 1 ELSE 0 END)
    BEGIN
        DELETE FROM api_tokens
         WHERE user_id = new.id
           AND ((role = 'admin' AND new.role NOT IN ('super-admin', 'admin'))
             OR (role = 'super-admin' AND new.role <> 'super-admin'));
        UPDATE sessions
           SET revoked_at = strftime('%Y-%m-%dT%H:%M:%SZ', 'now')
         WHERE user_id = new.id AND revoked_at IS NULL;
    END;

UPDATE users
   SET role = 'super-admin'
 WHERE role = 'admin'
   AND id = (SELECT id FROM users ORDER BY created_at, rowid LIMIT 1)
   AND NOT EXISTS (SELECT 1 FROM users WHERE role = 'super-admin');

PRAGMA foreign_keys=ON;
