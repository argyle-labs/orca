//! REST/MCP API bearer token storage.
//!
//! Rows store `sha256(plaintext)` only — the raw token is returned exactly
//! once from `auth.token_create` and is unrecoverable from the DB. Lookups
//! by hash are O(1) via `idx_api_tokens_hash`.

use anyhow::Result;
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ApiToken {
    pub id: String,
    pub name: String,
    pub role: String,
    pub created_at: String,
    pub last_used_at: Option<String>,
    pub expires_at: Option<String>,
    pub user_id: Option<String>,
    /// Data-mutation opt-in. When true, this (typically `read`-role) token may
    /// invoke `DATA_MUTATION` tools that would otherwise require admin. Never
    /// unlocks control-plane admin tools. Default false.
    pub can_mutate: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApiTokenLookup {
    pub id: String,
    pub name: String,
    pub role: String,
    pub expires_at: Option<String>,
    pub user_id: Option<String>,
    pub can_mutate: bool,
}

#[derive(Debug, Clone, Copy)]
pub struct NewApiToken<'a> {
    pub id: &'a str,
    pub name: &'a str,
    pub token_hash: &'a str,
    pub role: &'a str,
    pub created_at: &'a str,
    pub expires_at: Option<&'a str>,
    pub user_id: Option<&'a str>,
    pub can_mutate: bool,
}

pub fn insert(conn: &Connection, token: &NewApiToken<'_>) -> Result<ApiToken> {
    let NewApiToken {
        id,
        name,
        token_hash,
        role,
        created_at,
        expires_at,
        user_id,
        can_mutate,
    } = *token;
    conn.execute(
        "INSERT INTO api_tokens (id, name, token_hash, role, created_at, expires_at, user_id, can_mutate)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
        params![id, name, token_hash, role, created_at, expires_at, user_id, can_mutate],
    )?;
    Ok(ApiToken {
        id: id.to_owned(),
        name: name.to_owned(),
        role: role.to_owned(),
        created_at: created_at.to_owned(),
        last_used_at: None,
        expires_at: expires_at.map(ToOwned::to_owned),
        user_id: user_id.map(ToOwned::to_owned),
        can_mutate,
    })
}

/// All tokens, newest first. Excludes `token_hash`.
pub fn list(conn: &Connection) -> Result<Vec<ApiToken>> {
    let mut stmt = conn.prepare(
        "SELECT id, name, role, created_at, last_used_at, expires_at, user_id, can_mutate
         FROM api_tokens ORDER BY created_at DESC",
    )?;
    let rows = stmt.query_map([], row_from)?;
    Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
}

/// Resolve a token hash to its identity row, or `None` if no match.
pub fn find_by_hash(conn: &Connection, token_hash: &str) -> Result<Option<ApiTokenLookup>> {
    let r = conn
        .query_row(
            "SELECT id, name, role, expires_at, user_id, can_mutate FROM api_tokens
             WHERE token_hash = ?1
               AND (user_id IS NULL OR EXISTS (SELECT 1 FROM users u WHERE u.id = api_tokens.user_id))",
            params![token_hash],
            |r| {
                Ok(ApiTokenLookup {
                    id: r.get(0)?,
                    name: r.get(1)?,
                    role: r.get(2)?,
                    expires_at: r.get(3)?,
                    user_id: r.get(4)?,
                    can_mutate: r.get(5)?,
                })
            },
        )
        .optional()?;
    Ok(r)
}

/// Stamp `last_used_at`. Cheap — best-effort, ignore failure at the caller.
pub fn touch(conn: &Connection, id: &str, now: &str) -> Result<()> {
    conn.execute(
        "UPDATE api_tokens SET last_used_at = ?2 WHERE id = ?1",
        params![id, now],
    )?;
    Ok(())
}

/// Revoke a token by id. Returns true if a row was deleted.
pub fn revoke(conn: &Connection, id: &str) -> Result<bool> {
    let n = conn.execute("DELETE FROM api_tokens WHERE id = ?1", params![id])?;
    Ok(n > 0)
}

/// Total token count. Used by the localhost-bootstrap gate: if zero tokens
/// exist, `/api/auth.token_create` from 127.0.0.1 is allowed without auth.
pub fn count(conn: &Connection) -> Result<i64> {
    let n: i64 = conn.query_row("SELECT COUNT(*) FROM api_tokens", [], |r| r.get(0))?;
    Ok(n)
}

fn row_from(r: &rusqlite::Row<'_>) -> rusqlite::Result<ApiToken> {
    Ok(ApiToken {
        id: r.get(0)?,
        name: r.get(1)?,
        role: r.get(2)?,
        created_at: r.get(3)?,
        last_used_at: r.get(4)?,
        expires_at: r.get(5)?,
        user_id: r.get(6)?,
        can_mutate: r.get(7)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use db::testing::test_conn;

    fn insert_user(conn: &Connection, id: &str) {
        conn.execute(
            "INSERT INTO users (id, username, username_lower, password_hash, role, created_at, password_updated_at, updated_at)
             VALUES (?1, ?1, ?1, 'h', 'admin', 't', 't', 't')",
            params![id],
        )
        .unwrap();
    }

    #[test]
    fn insert_lookup_revoke_roundtrip() {
        let conn = test_conn().unwrap();
        insert_user(&conn, "u_alice");
        let row = insert(
            &conn,
            &NewApiToken {
                id: "01J000000000000000000000AA",
                name: "ci",
                token_hash: "deadbeef",
                role: "admin",
                created_at: "2026-05-15T00:00:00Z",
                expires_at: None,
                user_id: Some("u_alice"),
                can_mutate: true,
            },
        )
        .unwrap();
        assert_eq!(row.name, "ci");
        assert_eq!(row.user_id.as_deref(), Some("u_alice"));
        assert!(row.can_mutate);
        assert_eq!(count(&conn).unwrap(), 1);

        let hit = find_by_hash(&conn, "deadbeef").unwrap().unwrap();
        assert_eq!(hit.id, row.id);
        assert_eq!(hit.role, "admin");
        assert_eq!(hit.user_id.as_deref(), Some("u_alice"));
        assert!(hit.can_mutate);

        touch(&conn, &row.id, "2026-05-15T00:00:01Z").unwrap();
        let after = list(&conn).unwrap();
        assert_eq!(
            after[0].last_used_at.as_deref(),
            Some("2026-05-15T00:00:01Z")
        );

        assert!(revoke(&conn, &row.id).unwrap());
        assert_eq!(count(&conn).unwrap(), 0);
        assert!(find_by_hash(&conn, "deadbeef").unwrap().is_none());
    }

    #[test]
    fn unique_name_and_hash() {
        let conn = test_conn().unwrap();
        insert(
            &conn,
            &NewApiToken {
                id: "id1",
                name: "n",
                token_hash: "h1",
                role: "admin",
                created_at: "t",
                expires_at: None,
                user_id: None,
                can_mutate: false,
            },
        )
        .unwrap();
        assert!(
            insert(
                &conn,
                &NewApiToken {
                    id: "id2",
                    name: "n",
                    token_hash: "h2",
                    role: "admin",
                    created_at: "t",
                    expires_at: None,
                    user_id: None,
                    can_mutate: false
                }
            )
            .is_err()
        );
        assert!(
            insert(
                &conn,
                &NewApiToken {
                    id: "id3",
                    name: "n3",
                    token_hash: "h1",
                    role: "admin",
                    created_at: "t",
                    expires_at: None,
                    user_id: None,
                    can_mutate: false
                }
            )
            .is_err()
        );
    }

    #[test]
    fn token_of_a_deleted_user_no_longer_resolves() {
        let conn = test_conn().unwrap();
        insert_user(&conn, "u_bob");
        insert(
            &conn,
            &NewApiToken {
                id: "t1",
                name: "n",
                token_hash: "h1",
                role: "admin",
                created_at: "t",
                expires_at: None,
                user_id: Some("u_bob"),
                can_mutate: true,
            },
        )
        .unwrap();
        insert(
            &conn,
            &NewApiToken {
                id: "t2",
                name: "legacy",
                token_hash: "h2",
                role: "admin",
                created_at: "t",
                expires_at: None,
                user_id: None,
                can_mutate: false,
            },
        )
        .unwrap();
        assert!(find_by_hash(&conn, "h1").unwrap().is_some());
        conn.execute("DELETE FROM users WHERE id = 'u_bob'", [])
            .unwrap();
        assert!(find_by_hash(&conn, "h1").unwrap().is_none());
        assert!(find_by_hash(&conn, "h2").unwrap().is_some());
    }
}
