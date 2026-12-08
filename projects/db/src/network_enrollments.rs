//! Each user's enrollment on a registered network. The enrollment row
//! is mesh-replicated so every member can see who owns it and route there;
//! the grants live only on the owning member, which alone acts on them. A
//! revoked enrollment stays as an inactive row rather than disappearing.

use anyhow::Result;
use rusqlite::{Connection, OptionalExtension, params};

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize, derive::Replicated)]
#[replicate(
    crate = ::macro_runtime,
    table = "network_enrollments",
    lww = "updated_at",
    unique = "user_network",
    peer_writable = "user_network,user_id,network_id,owner_member,login,enrollment_ref,invited_at,active",
    verify = verify_peer_row
)]
pub struct NetworkEnrollmentRow {
    pub id: String,
    pub user_network: String,
    pub user_id: String,
    pub network_id: String,
    pub owner_member: String,
    pub login: Option<String>,
    pub enrollment_ref: Option<String>,
    pub invited_at: Option<String>,
    pub active: bool,
    pub updated_at: String,
}

/// A peer's copy never changes an active enrollment this member owns (it
/// holds the grants), never moves an active enrollment to another owner, and
/// never revives a local tombstone.
fn verify_peer_row(conn: &Connection, row: &NetworkEnrollmentRow) -> bool {
    let local = conn
        .query_row(
            "SELECT e.owner_member, e.active, g.user_network IS NOT NULL
             FROM network_enrollments e
             LEFT JOIN network_enrollment_grants g ON g.user_network = e.user_network
             WHERE e.user_network = ?1",
            params![row.user_network],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, bool>(1)?,
                    r.get::<_, bool>(2)?,
                ))
            },
        )
        .optional();
    match local {
        Ok(None) => true,
        Ok(Some((_, false, _))) => !row.active,
        Ok(Some((_, true, true))) => false,
        Ok(Some((owner, true, false))) => owner == row.owner_member,
        Err(_) => false,
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NetworkEnrollment {
    pub owner_member: String,
    pub login: Option<String>,
    pub enrollment_ref: Option<String>,
    /// When the provider's invitation was sent; the expiry clock.
    pub invited_at: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Grants {
    /// The granted `AccessGrant`s as JSON, re-resolved on every reconcile.
    pub grants: String,
    pub allow_control_plane: bool,
}

/// An enrollment row as stored, active or not.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Enrolled {
    pub user_id: String,
    pub network_id: String,
    pub enrollment: NetworkEnrollment,
    pub active: bool,
    pub updated_at: String,
}

fn key(user_id: &str, network_id: &str) -> String {
    format!("{user_id}/{network_id}")
}

const SELECT: &str = "SELECT user_id, network_id, updated_at, active, owner_member, login,
        enrollment_ref, invited_at FROM network_enrollments";

fn enrolled(r: &rusqlite::Row<'_>) -> rusqlite::Result<Enrolled> {
    Ok(Enrolled {
        user_id: r.get(0)?,
        network_id: r.get(1)?,
        updated_at: r.get(2)?,
        active: r.get(3)?,
        enrollment: NetworkEnrollment {
            owner_member: r.get(4)?,
            login: r.get(5)?,
            enrollment_ref: r.get(6)?,
            invited_at: r.get(7)?,
        },
    })
}

/// The stored row, tombstone included.
pub fn row(conn: &Connection, user_id: &str, network_id: &str) -> Result<Option<Enrolled>> {
    Ok(conn
        .query_row(
            &format!("{SELECT} WHERE user_network = ?1"),
            params![key(user_id, network_id)],
            enrolled,
        )
        .optional()?)
}

pub fn get(
    conn: &Connection,
    user_id: &str,
    network_id: &str,
) -> Result<Option<NetworkEnrollment>> {
    Ok(row(conn, user_id, network_id)?
        .filter(|e| e.active)
        .map(|e| e.enrollment))
}

pub fn put(
    conn: &Connection,
    user_id: &str,
    network_id: &str,
    e: &NetworkEnrollment,
    now: &str,
) -> Result<()> {
    conn.execute(
        "INSERT INTO network_enrollments
             (id, user_network, user_id, network_id, owner_member, login, enrollment_ref,
              invited_at, active, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, 1, ?9)
         ON CONFLICT(user_network) DO UPDATE SET
             owner_member   = excluded.owner_member,
             login          = excluded.login,
             enrollment_ref = excluded.enrollment_ref,
             invited_at     = excluded.invited_at,
             active         = 1,
             updated_at     = excluded.updated_at",
        params![
            utils::id::new(),
            key(user_id, network_id),
            user_id,
            network_id,
            e.owner_member,
            e.login,
            e.enrollment_ref,
            e.invited_at,
            now
        ],
    )?;
    Ok(())
}

/// Mark the enrollment revoked and empty its grants. Returns whether an active
/// one existed.
pub fn clear(conn: &Connection, user_id: &str, network_id: &str, now: &str) -> Result<bool> {
    let k = key(user_id, network_id);
    conn.execute(
        "UPDATE network_enrollment_grants SET grants = '[]', allow_control_plane = 0
         WHERE user_network = ?1",
        params![k],
    )?;
    Ok(conn.execute(
        "UPDATE network_enrollments
         SET active = 0, login = NULL, enrollment_ref = NULL, invited_at = NULL, updated_at = ?2
         WHERE user_network = ?1 AND active = 1",
        params![k, now],
    )? > 0)
}

pub fn grants(conn: &Connection, user_id: &str, network_id: &str) -> Result<Option<Grants>> {
    Ok(conn
        .query_row(
            "SELECT grants, allow_control_plane FROM network_enrollment_grants
             WHERE user_network = ?1",
            params![key(user_id, network_id)],
            |r| {
                Ok(Grants {
                    grants: r.get(0)?,
                    allow_control_plane: r.get(1)?,
                })
            },
        )
        .optional()?)
}

pub fn put_grants(conn: &Connection, user_id: &str, network_id: &str, g: &Grants) -> Result<()> {
    conn.execute(
        "INSERT INTO network_enrollment_grants (user_network, grants, allow_control_plane)
         VALUES (?1, ?2, ?3)
         ON CONFLICT(user_network) DO UPDATE SET
             grants = excluded.grants, allow_control_plane = excluded.allow_control_plane",
        params![key(user_id, network_id), g.grants, g.allow_control_plane],
    )?;
    Ok(())
}

/// Active enrollments owned by `member`.
pub fn active_owned_by(conn: &Connection, member: &str) -> Result<Vec<Enrolled>> {
    let mut stmt = conn.prepare(&format!(
        "{SELECT} WHERE active = 1 AND owner_member = ?1 ORDER BY user_network"
    ))?;
    let rows = stmt
        .query_map(params![member], enrolled)?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::test_conn;

    const HERE: &str = "member-a";
    const NET: &str = "01900000-0000-7000-8000-0000000000c3";

    fn sample() -> NetworkEnrollment {
        NetworkEnrollment {
            owner_member: HERE.into(),
            login: Some("alice@example.com".into()),
            enrollment_ref: Some("29214".into()),
            invited_at: Some("2026-12-06T00:00:00Z".into()),
        }
    }

    fn peer_row(uid: &str, owner: &str, active: bool) -> NetworkEnrollmentRow {
        NetworkEnrollmentRow {
            id: utils::id::new(),
            user_network: key(uid, NET),
            user_id: uid.into(),
            network_id: NET.into(),
            owner_member: owner.into(),
            login: Some("alice@example.com".into()),
            enrollment_ref: None,
            invited_at: None,
            active,
            updated_at: "2026-12-09T00:00:00Z".into(),
        }
    }

    #[test]
    fn put_get_per_network_and_update_in_place() {
        let conn = test_conn();
        let uid = utils::id::new();
        assert_eq!(get(&conn, &uid, NET).unwrap(), None);
        put(&conn, &uid, NET, &sample(), "2026-12-06T00:00:00Z").unwrap();
        assert_eq!(get(&conn, &uid, NET).unwrap(), Some(sample()));
        assert_eq!(get(&conn, &uid, "other-network").unwrap(), None);
        let accepted = NetworkEnrollment {
            enrollment_ref: None,
            ..sample()
        };
        put(&conn, &uid, NET, &accepted, "2026-12-07T00:00:00Z").unwrap();
        assert_eq!(get(&conn, &uid, NET).unwrap(), Some(accepted));
        let mine = active_owned_by(&conn, HERE).unwrap();
        assert_eq!(mine.len(), 1);
        assert_eq!(mine[0].updated_at, "2026-12-07T00:00:00Z");
        assert!(active_owned_by(&conn, "member-b").unwrap().is_empty());
    }

    #[test]
    fn clearing_leaves_a_tombstone_and_empties_the_grants() {
        let conn = test_conn();
        let uid = utils::id::new();
        put(&conn, &uid, NET, &sample(), "2026-12-06T00:00:00Z").unwrap();
        let g = Grants {
            grants: r#"[{"kind":"service","name":"sonarr"}]"#.into(),
            allow_control_plane: true,
        };
        put_grants(&conn, &uid, NET, &g).unwrap();
        assert_eq!(grants(&conn, &uid, NET).unwrap(), Some(g));
        assert!(clear(&conn, &uid, NET, "2026-12-08T00:00:00Z").unwrap());
        assert!(!clear(&conn, &uid, NET, "2026-12-09T00:00:00Z").unwrap());
        assert_eq!(get(&conn, &uid, NET).unwrap(), None);
        let tomb = row(&conn, &uid, NET).unwrap().unwrap();
        assert!(!tomb.active);
        assert_eq!(tomb.updated_at, "2026-12-08T00:00:00Z");
        assert_eq!(
            grants(&conn, &uid, NET).unwrap(),
            Some(Grants {
                grants: "[]".into(),
                allow_control_plane: false
            })
        );
    }

    #[test]
    fn peers_cannot_touch_owned_rows_move_owners_or_revive_tombstones() {
        let conn = test_conn();
        let fresh = utils::id::new();
        assert!(verify_peer_row(&conn, &peer_row(&fresh, "member-b", true)));

        let owned = utils::id::new();
        put(&conn, &owned, NET, &sample(), "2026-12-06T00:00:00Z").unwrap();
        put_grants(&conn, &owned, NET, &Grants::default()).unwrap();
        assert!(!verify_peer_row(&conn, &peer_row(&owned, HERE, true)));
        assert!(!verify_peer_row(&conn, &peer_row(&owned, HERE, false)));
        clear(&conn, &owned, NET, "2026-12-07T00:00:00Z").unwrap();
        assert!(!verify_peer_row(&conn, &peer_row(&owned, "member-b", true)));

        let seen = utils::id::new();
        let theirs = NetworkEnrollment {
            owner_member: "member-b".into(),
            ..sample()
        };
        put(&conn, &seen, NET, &theirs, "2026-12-06T00:00:00Z").unwrap();
        assert!(verify_peer_row(&conn, &peer_row(&seen, "member-b", true)));
        assert!(verify_peer_row(&conn, &peer_row(&seen, "member-b", false)));
        assert!(!verify_peer_row(&conn, &peer_row(&seen, "member-c", true)));
        clear(&conn, &seen, NET, "2026-12-07T00:00:00Z").unwrap();
        assert!(!verify_peer_row(&conn, &peer_row(&seen, "member-b", true)));
        assert!(verify_peer_row(&conn, &peer_row(&seen, "member-b", false)));
    }
}
