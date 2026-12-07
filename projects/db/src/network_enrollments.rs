//! What a network-access provider handed back for a user, so revoke can find it.

use anyhow::Result;
use rusqlite::{Connection, OptionalExtension, params};

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NetworkEnrollment {
    pub login: Option<String>,
    pub enrollment_ref: Option<String>,
}

pub fn get(conn: &Connection, user_id: &str, provider: &str) -> Result<Option<NetworkEnrollment>> {
    Ok(conn
        .query_row(
            "SELECT login, enrollment_ref FROM network_enrollments
             WHERE user_id = ?1 AND provider = ?2",
            params![user_id, provider],
            |r| {
                Ok(NetworkEnrollment {
                    login: r.get(0)?,
                    enrollment_ref: r.get(1)?,
                })
            },
        )
        .optional()?)
}

pub fn put(
    conn: &Connection,
    user_id: &str,
    provider: &str,
    enrollment: &NetworkEnrollment,
    now: &str,
) -> Result<()> {
    conn.execute(
        "INSERT INTO network_enrollments (user_id, provider, login, enrollment_ref, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5)
         ON CONFLICT(user_id, provider) DO UPDATE SET
             login          = excluded.login,
             enrollment_ref = excluded.enrollment_ref,
             updated_at     = excluded.updated_at",
        params![
            user_id,
            provider,
            enrollment.login,
            enrollment.enrollment_ref,
            now
        ],
    )?;
    Ok(())
}

/// Enrollments with an outstanding invitation, as `(user_id, provider, enrollment, updated_at)`.
pub fn pending(conn: &Connection) -> Result<Vec<(String, String, NetworkEnrollment, String)>> {
    let mut stmt = conn.prepare(
        "SELECT user_id, provider, login, enrollment_ref, updated_at FROM network_enrollments
         WHERE enrollment_ref IS NOT NULL",
    )?;
    let rows = stmt
        .query_map([], |r| {
            Ok((
                r.get(0)?,
                r.get(1)?,
                NetworkEnrollment {
                    login: r.get(2)?,
                    enrollment_ref: r.get(3)?,
                },
                r.get(4)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

pub fn delete(conn: &Connection, user_id: &str, provider: &str) -> Result<bool> {
    Ok(conn.execute(
        "DELETE FROM network_enrollments WHERE user_id = ?1 AND provider = ?2",
        params![user_id, provider],
    )? > 0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::test_conn;

    #[test]
    fn put_get_delete_round_trip_per_provider() {
        let conn = test_conn();
        let uid = utils::id::new();
        assert_eq!(get(&conn, &uid, "tailscale").unwrap(), None);
        let e = NetworkEnrollment {
            login: Some("alice@example.com".into()),
            enrollment_ref: Some("29214".into()),
        };
        put(&conn, &uid, "tailscale", &e, "2026-12-06T00:00:00Z").unwrap();
        assert_eq!(get(&conn, &uid, "tailscale").unwrap(), Some(e.clone()));
        assert_eq!(get(&conn, &uid, "wireguard").unwrap(), None);
        let moved = NetworkEnrollment {
            enrollment_ref: None,
            ..e.clone()
        };
        put(&conn, &uid, "tailscale", &moved, "2026-12-07T00:00:00Z").unwrap();
        assert_eq!(get(&conn, &uid, "tailscale").unwrap(), Some(moved));
        assert!(pending(&conn).unwrap().is_empty());
        put(&conn, &uid, "tailscale", &e, "2026-12-08T00:00:00Z").unwrap();
        let p = pending(&conn).unwrap();
        assert_eq!(p.len(), 1);
        assert_eq!(p[0].2, e);
        assert_eq!(p[0].3, "2026-12-08T00:00:00Z");
        assert!(delete(&conn, &uid, "tailscale").unwrap());
        assert!(!delete(&conn, &uid, "tailscale").unwrap());
    }
}
