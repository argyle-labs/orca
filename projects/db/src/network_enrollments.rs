//! What a network-access provider was asked for and handed back per user, so
//! any member can reconcile, expire and revoke it. Mesh-replicated; a revoked
//! enrollment becomes an inactive row rather than disappearing.

use anyhow::Result;
use rusqlite::{Connection, OptionalExtension, params};

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize, derive::Replicated)]
#[replicate(crate = ::macro_runtime, table = "network_enrollments", lww = "updated_at", unique = "user_provider")]
pub struct NetworkEnrollmentRow {
    pub id: String,
    pub user_provider: String,
    pub user_id: String,
    pub provider: String,
    pub login: Option<String>,
    pub enrollment_ref: Option<String>,
    pub grants: String,
    pub allow_control_plane: bool,
    pub active: bool,
    pub updated_at: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NetworkEnrollment {
    pub login: Option<String>,
    pub enrollment_ref: Option<String>,
    /// The granted `AccessGrant`s as JSON, re-resolved on every reconcile.
    pub grants: String,
    pub allow_control_plane: bool,
}

/// An active enrollment with who and where it belongs to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Enrolled {
    pub user_id: String,
    pub provider: String,
    pub enrollment: NetworkEnrollment,
    pub updated_at: String,
}

fn key(user_id: &str, provider: &str) -> String {
    format!("{user_id}/{provider}")
}

fn enrollment(r: &rusqlite::Row<'_>, at: usize) -> rusqlite::Result<NetworkEnrollment> {
    Ok(NetworkEnrollment {
        login: r.get(at)?,
        enrollment_ref: r.get(at + 1)?,
        grants: r.get(at + 2)?,
        allow_control_plane: r.get(at + 3)?,
    })
}

pub fn get(conn: &Connection, user_id: &str, provider: &str) -> Result<Option<NetworkEnrollment>> {
    Ok(conn
        .query_row(
            "SELECT login, enrollment_ref, grants, allow_control_plane FROM network_enrollments
             WHERE user_provider = ?1 AND active = 1",
            params![key(user_id, provider)],
            |r| enrollment(r, 0),
        )
        .optional()?)
}

pub fn put(
    conn: &Connection,
    user_id: &str,
    provider: &str,
    e: &NetworkEnrollment,
    now: &str,
) -> Result<()> {
    conn.execute(
        "INSERT INTO network_enrollments
             (id, user_provider, user_id, provider, login, enrollment_ref, grants,
              allow_control_plane, active, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, 1, ?9)
         ON CONFLICT(user_provider) DO UPDATE SET
             login               = excluded.login,
             enrollment_ref      = excluded.enrollment_ref,
             grants              = excluded.grants,
             allow_control_plane = excluded.allow_control_plane,
             active              = 1,
             updated_at          = excluded.updated_at",
        params![
            utils::id::new(),
            key(user_id, provider),
            user_id,
            provider,
            e.login,
            e.enrollment_ref,
            e.grants,
            e.allow_control_plane,
            now
        ],
    )?;
    Ok(())
}

/// Mark the enrollment revoked. Returns whether an active one existed.
pub fn clear(conn: &Connection, user_id: &str, provider: &str, now: &str) -> Result<bool> {
    Ok(conn.execute(
        "UPDATE network_enrollments
         SET active = 0, login = NULL, enrollment_ref = NULL, grants = '[]', updated_at = ?2
         WHERE user_provider = ?1 AND active = 1",
        params![key(user_id, provider), now],
    )? > 0)
}

pub fn active(conn: &Connection) -> Result<Vec<Enrolled>> {
    let mut stmt = conn.prepare(
        "SELECT user_id, provider, updated_at, login, enrollment_ref, grants, allow_control_plane
         FROM network_enrollments WHERE active = 1 ORDER BY user_provider",
    )?;
    let rows = stmt
        .query_map([], |r| {
            Ok(Enrolled {
                user_id: r.get(0)?,
                provider: r.get(1)?,
                updated_at: r.get(2)?,
                enrollment: enrollment(r, 3)?,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::test_conn;

    fn sample() -> NetworkEnrollment {
        NetworkEnrollment {
            login: Some("alice@example.com".into()),
            enrollment_ref: Some("29214".into()),
            grants: r#"[{"kind":"service","name":"sonarr"}]"#.into(),
            allow_control_plane: false,
        }
    }

    #[test]
    fn put_get_per_provider_and_update_in_place() {
        let conn = test_conn();
        let uid = utils::id::new();
        assert_eq!(get(&conn, &uid, "tailscale").unwrap(), None);
        put(&conn, &uid, "tailscale", &sample(), "2026-12-06T00:00:00Z").unwrap();
        assert_eq!(get(&conn, &uid, "tailscale").unwrap(), Some(sample()));
        assert_eq!(get(&conn, &uid, "wireguard").unwrap(), None);
        let accepted = NetworkEnrollment {
            enrollment_ref: None,
            ..sample()
        };
        put(&conn, &uid, "tailscale", &accepted, "2026-12-07T00:00:00Z").unwrap();
        assert_eq!(get(&conn, &uid, "tailscale").unwrap(), Some(accepted));
        let all = active(&conn).unwrap();
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].updated_at, "2026-12-07T00:00:00Z");
    }

    #[test]
    fn clearing_leaves_an_inactive_tombstone() {
        let conn = test_conn();
        let uid = utils::id::new();
        put(&conn, &uid, "tailscale", &sample(), "2026-12-06T00:00:00Z").unwrap();
        assert!(clear(&conn, &uid, "tailscale", "2026-12-08T00:00:00Z").unwrap());
        assert!(!clear(&conn, &uid, "tailscale", "2026-12-09T00:00:00Z").unwrap());
        assert_eq!(get(&conn, &uid, "tailscale").unwrap(), None);
        assert!(active(&conn).unwrap().is_empty());
        let (n, at): (i64, String) = conn
            .query_row(
                "SELECT count(*), max(updated_at) FROM network_enrollments",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!((n, at.as_str()), (1, "2026-12-08T00:00:00Z"));
    }
}
