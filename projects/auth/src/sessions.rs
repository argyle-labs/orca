use anyhow::Result;
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Session {
    pub id: String,
    pub user_id: String,
    pub created_at: String,
    pub last_used_at: String,
    pub expires_at: String,
    pub client: Option<String>,
    pub client_verified: bool,
    pub insecure: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionWithUser {
    pub session_id: String,
    pub user_id: String,
    pub username: String,
    pub role: String,
    pub expires_at: String,
    pub can_mutate: bool,
    pub client: Option<String>,
    pub flags: SessionFlags,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SessionFlags {
    pub client_verified: bool,
    pub insecure: bool,
}

pub fn insert(
    conn: &Connection,
    id: &str,
    user_id: &str,
    now: &str,
    expires_at: &str,
) -> Result<Session> {
    insert_for_client(
        conn,
        &NewSession {
            id,
            user_id,
            client: None,
            client_verified: false,
            insecure: false,
            now,
            expires_at,
        },
    )
}

#[derive(Debug, Clone, Copy)]
pub struct NewSession<'a> {
    pub id: &'a str,
    pub user_id: &'a str,
    pub client: Option<&'a str>,
    pub client_verified: bool,
    pub insecure: bool,
    pub now: &'a str,
    pub expires_at: &'a str,
}

pub fn insert_for_client(conn: &Connection, s: &NewSession<'_>) -> Result<Session> {
    conn.execute(
        "INSERT INTO sessions
             (id, user_id, client, client_verified, insecure, created_at, last_used_at, expires_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?6, ?7)",
        params![
            s.id,
            s.user_id,
            s.client,
            s.client_verified,
            s.insecure,
            s.now,
            s.expires_at
        ],
    )?;
    Ok(Session {
        id: s.id.to_owned(),
        user_id: s.user_id.to_owned(),
        created_at: s.now.to_owned(),
        last_used_at: s.now.to_owned(),
        expires_at: s.expires_at.to_owned(),
        client: s.client.map(str::to_owned),
        client_verified: s.client_verified,
        insecure: s.insecure,
    })
}

pub fn find_active(conn: &Connection, id: &str) -> Result<Option<SessionWithUser>> {
    let r = conn
        .query_row(
            "SELECT s.id, s.user_id, u.username, u.role, s.expires_at, s.can_mutate, s.client,
                    s.client_verified, s.insecure
             FROM sessions s
             JOIN users u ON u.id = s.user_id
             WHERE s.id = ?1 AND s.revoked_at IS NULL",
            params![id],
            |r| {
                Ok(SessionWithUser {
                    session_id: r.get(0)?,
                    user_id: r.get(1)?,
                    username: r.get(2)?,
                    role: r.get(3)?,
                    expires_at: r.get(4)?,
                    can_mutate: r.get(5)?,
                    client: r.get(6)?,
                    flags: SessionFlags {
                        client_verified: r.get(7)?,
                        insecure: r.get(8)?,
                    },
                })
            },
        )
        .optional()?;
    Ok(r)
}

pub fn touch(conn: &Connection, id: &str, now: &str, new_expires_at: &str) -> Result<()> {
    conn.execute(
        "UPDATE sessions SET last_used_at = ?2, expires_at = ?3
         WHERE id = ?1 AND revoked_at IS NULL",
        params![id, now, new_expires_at],
    )?;
    Ok(())
}

pub fn revoke(conn: &Connection, id: &str, now: &str) -> Result<bool> {
    let n = conn.execute(
        "UPDATE sessions SET revoked_at = ?2 WHERE id = ?1 AND revoked_at IS NULL",
        params![id, now],
    )?;
    Ok(n > 0)
}

pub fn revoke_all_for_user(conn: &Connection, user_id: &str, now: &str) -> Result<usize> {
    let n = conn.execute(
        "UPDATE sessions SET revoked_at = ?2
         WHERE user_id = ?1 AND revoked_at IS NULL",
        params![user_id, now],
    )?;
    Ok(n)
}

pub fn prune(conn: &Connection, cutoff: &str) -> Result<usize> {
    let n = conn.execute(
        "DELETE FROM sessions WHERE expires_at < ?1 OR revoked_at IS NOT NULL",
        params![cutoff],
    )?;
    Ok(n)
}

#[cfg(test)]
mod tests {
    use super::*;
    use db::testing::test_conn;

    fn seed_user(conn: &Connection) -> String {
        identities::users::insert(
            conn,
            &identities::users::NewUser {
                id: "u1",
                username: "alice",
                password_hash: "$h$",
                role: "admin",
                now: "2026-05-15T00:00:00Z",
            },
        )
        .unwrap()
        .id
    }

    #[test]
    fn create_lookup_slide_revoke() {
        let conn = test_conn().unwrap();
        let uid = seed_user(&conn);

        insert(&conn, "s1", &uid, "t0", "t30").unwrap();
        let hit = find_active(&conn, "s1").unwrap().unwrap();
        assert_eq!(hit.user_id, uid);
        assert_eq!(hit.username, "alice");

        touch(&conn, "s1", "t1", "t31").unwrap();
        let after = find_active(&conn, "s1").unwrap().unwrap();
        assert_eq!(after.expires_at, "t31");

        assert!(revoke(&conn, "s1", "t2").unwrap());
        assert!(find_active(&conn, "s1").unwrap().is_none());
    }

    #[test]
    fn a_client_session_is_its_own_row_and_revokes_alone() {
        let conn = test_conn().unwrap();
        let uid = seed_user(&conn);
        insert(&conn, "cli", &uid, "t0", "t30").unwrap();
        insert_for_client(
            &conn,
            &NewSession {
                id: "app",
                user_id: &uid,
                client: Some("Keelhaven"),
                client_verified: true,
                insecure: true,
                now: "t0",
                expires_at: "t30",
            },
        )
        .unwrap();
        let app = find_active(&conn, "app").unwrap().unwrap();
        assert_eq!(app.client.as_deref(), Some("Keelhaven"));
        assert!(app.flags.client_verified && app.flags.insecure);
        assert!(revoke(&conn, "app", "t1").unwrap());
        assert!(find_active(&conn, "app").unwrap().is_none());
        let cli = find_active(&conn, "cli").unwrap().unwrap();
        assert_eq!(cli.client, None);
    }

    #[test]
    fn revoke_all_for_user_clears_every_active() {
        let conn = test_conn().unwrap();
        let uid = seed_user(&conn);
        insert(&conn, "s1", &uid, "t0", "t30").unwrap();
        insert(&conn, "s2", &uid, "t0", "t30").unwrap();
        insert(&conn, "s3", &uid, "t0", "t30").unwrap();
        assert_eq!(revoke_all_for_user(&conn, &uid, "t1").unwrap(), 3);
        assert!(find_active(&conn, "s1").unwrap().is_none());
        assert_eq!(revoke_all_for_user(&conn, &uid, "t2").unwrap(), 0);
    }
}
