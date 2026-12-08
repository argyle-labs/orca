//! Each user's enrollment on a registered network. The enrollment row is
//! mesh-replicated so every member can see who owns it and route there, but
//! only the owning member writes it and only rows it sent are accepted; the
//! grants live only on the owner. A revoked enrollment stays as an inactive
//! row, and the owner's next enrollment revives it everywhere.

use anyhow::Result;
use rusqlite::{Connection, OptionalExtension, params};

use crate::network_origin::{Merge, no_peer_delete};

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize, derive::Replicated)]
#[replicate(
    crate = ::macro_runtime,
    table = "network_enrollments",
    lww = "updated_at",
    unique = "user_network",
    peer_writable = "user_network,user_id,network_id,owner_member,origin_member,generation,login,enrollment_ref,invited_at,pending,active",
    verify = verify_peer_row,
    peer_delete = no_peer_delete
)]
pub struct NetworkEnrollmentRow {
    pub id: String,
    pub user_network: String,
    pub user_id: String,
    pub network_id: String,
    pub owner_member: String,
    pub origin_member: String,
    pub generation: i64,
    pub login: Option<String>,
    pub enrollment_ref: Option<String>,
    pub invited_at: Option<String>,
    pub pending: bool,
    pub active: bool,
    pub updated_at: String,
}

fn verify_peer_row(conn: &Connection, row: &NetworkEnrollmentRow) -> bool {
    Merge::current(conn).is_some_and(|m| accepts(conn, &m, row))
}

/// A peer row is accepted only from its owner, which must be the sender and
/// not this member, with its key matching its columns, and only as a newer
/// generation of that owner's own row. Ownership never moves by replication.
fn accepts(conn: &Connection, m: &Merge, row: &NetworkEnrollmentRow) -> bool {
    if row.user_network != key(&row.user_id, &row.network_id)
        || row.origin_member != row.owner_member
        || !m.sent_by_origin(&row.owner_member)
    {
        return false;
    }
    let local = conn
        .query_row(
            "SELECT id, owner_member, generation FROM network_enrollments
             WHERE user_network = ?1 OR id = ?2",
            params![row.user_network, row.id],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, i64>(2)?,
                ))
            },
        )
        .optional();
    match local {
        Ok(None) => true,
        Ok(Some((id, owner, generation))) => {
            id == row.id && owner == row.owner_member && row.generation > generation
        }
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
    /// Recorded before the provider is called; cleared once it answered.
    pub pending: bool,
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
    pub generation: i64,
    pub active: bool,
    pub updated_at: String,
}

pub fn key(user_id: &str, network_id: &str) -> String {
    format!("{user_id}/{network_id}")
}

const SELECT: &str = "SELECT user_id, network_id, updated_at, active, owner_member, login,
        enrollment_ref, invited_at, pending, generation FROM network_enrollments";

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
            pending: r.get(8)?,
        },
        generation: r.get(9)?,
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

/// This member's own write: it becomes (or stays) the owner and origin, and
/// the generation rises so peers accept it, reviving a tombstone too.
pub fn put(
    conn: &Connection,
    user_id: &str,
    network_id: &str,
    e: &NetworkEnrollment,
    now: &str,
) -> Result<()> {
    conn.execute(
        "INSERT INTO network_enrollments
             (id, user_network, user_id, network_id, owner_member, origin_member, generation,
              login, enrollment_ref, invited_at, pending, active, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?5, 1, ?6, ?7, ?8, ?9, 1, ?10)
         ON CONFLICT(user_network) DO UPDATE SET
             owner_member   = excluded.owner_member,
             origin_member  = excluded.origin_member,
             generation     = network_enrollments.generation + 1,
             login          = excluded.login,
             enrollment_ref = excluded.enrollment_ref,
             invited_at     = excluded.invited_at,
             pending        = excluded.pending,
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
            e.pending,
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
         SET active = 0, pending = 0, login = NULL, enrollment_ref = NULL, invited_at = NULL,
             generation = generation + 1, updated_at = ?2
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
    const PEER: &str = "member-b";
    const NET: &str = "01900000-0000-7000-8000-0000000000c3";

    fn conn_here() -> Connection {
        let conn = test_conn();
        crate::settings::set(&conn, crate::config_store::LOCAL_SYSTEM_ID_SETTING, HERE).unwrap();
        conn
    }

    fn sample(owner: &str) -> NetworkEnrollment {
        NetworkEnrollment {
            owner_member: owner.into(),
            login: Some("alice@example.com".into()),
            enrollment_ref: Some("29214".into()),
            invited_at: Some("2026-11-06T00:00:00Z".into()),
            pending: false,
        }
    }

    fn exported(conn: &Connection, uid: &str) -> NetworkEnrollmentRow {
        conn.query_row(
            "SELECT id, user_network, user_id, network_id, owner_member, origin_member, generation,
                    login, enrollment_ref, invited_at, pending, active, updated_at
             FROM network_enrollments WHERE user_network = ?1",
            params![key(uid, NET)],
            |r| {
                Ok(NetworkEnrollmentRow {
                    id: r.get(0)?,
                    user_network: r.get(1)?,
                    user_id: r.get(2)?,
                    network_id: r.get(3)?,
                    owner_member: r.get(4)?,
                    origin_member: r.get(5)?,
                    generation: r.get(6)?,
                    login: r.get(7)?,
                    enrollment_ref: r.get(8)?,
                    invited_at: r.get(9)?,
                    pending: r.get(10)?,
                    active: r.get(11)?,
                    updated_at: r.get(12)?,
                })
            },
        )
        .unwrap()
    }

    fn peer_row(uid: &str, owner: &str, generation: i64, active: bool) -> NetworkEnrollmentRow {
        NetworkEnrollmentRow {
            id: utils::id::new(),
            user_network: key(uid, NET),
            user_id: uid.into(),
            network_id: NET.into(),
            owner_member: owner.into(),
            origin_member: owner.into(),
            generation,
            login: Some("alice@example.com".into()),
            enrollment_ref: None,
            invited_at: None,
            pending: false,
            active,
            updated_at: format!("2026-11-0{generation}T00:00:00Z"),
        }
    }

    fn merge_from(conn: &Connection, sender: &str, rows: Vec<NetworkEnrollmentRow>) -> usize {
        macro_runtime::replicate_table::with_merge_peer(sender, || {
            crate::replicate::merge_bundle(
                conn,
                [(
                    "network_enrollments".to_string(),
                    serde_json::to_value(rows).unwrap(),
                )]
                .into(),
            )
            .unwrap()
        })
    }

    fn merge(sender: &str) -> Merge {
        Merge {
            sender: sender.into(),
            local: HERE.into(),
        }
    }

    #[test]
    fn put_get_per_network_and_update_in_place() {
        let conn = conn_here();
        let uid = utils::id::new();
        assert_eq!(get(&conn, &uid, NET).unwrap(), None);
        put(&conn, &uid, NET, &sample(HERE), "2026-11-06T00:00:00Z").unwrap();
        assert_eq!(get(&conn, &uid, NET).unwrap(), Some(sample(HERE)));
        assert_eq!(get(&conn, &uid, "other-network").unwrap(), None);
        let accepted = NetworkEnrollment {
            enrollment_ref: None,
            ..sample(HERE)
        };
        put(&conn, &uid, NET, &accepted, "2026-11-07T00:00:00Z").unwrap();
        assert_eq!(get(&conn, &uid, NET).unwrap(), Some(accepted));
        let mine = active_owned_by(&conn, HERE).unwrap();
        assert_eq!((mine.len(), mine[0].generation), (1, 2));
        assert!(active_owned_by(&conn, PEER).unwrap().is_empty());
    }

    #[test]
    fn clearing_leaves_a_tombstone_a_new_generation_and_no_grants() {
        let conn = conn_here();
        let uid = utils::id::new();
        put(&conn, &uid, NET, &sample(HERE), "2026-11-06T00:00:00Z").unwrap();
        let g = Grants {
            grants: r#"[{"kind":"service","name":"sonarr"}]"#.into(),
            allow_control_plane: true,
        };
        put_grants(&conn, &uid, NET, &g).unwrap();
        assert!(clear(&conn, &uid, NET, "2026-11-08T00:00:00Z").unwrap());
        assert!(!clear(&conn, &uid, NET, "2026-11-09T00:00:00Z").unwrap());
        let tomb = row(&conn, &uid, NET).unwrap().unwrap();
        assert!(!tomb.active);
        assert_eq!(tomb.generation, 2);
        assert_eq!(grants(&conn, &uid, NET).unwrap().unwrap().grants, "[]");
        put(&conn, &uid, NET, &sample(HERE), "2026-11-10T00:00:00Z").unwrap();
        let revived = row(&conn, &uid, NET).unwrap().unwrap();
        assert!(revived.active && revived.generation == 3);
    }

    #[test]
    fn a_peer_cannot_plant_a_row_naming_this_member_as_owner() {
        let conn = conn_here();
        let uid = utils::id::new();
        assert!(!accepts(
            &conn,
            &merge(HERE),
            &peer_row(&uid, HERE, 1, true)
        ));
        assert!(!accepts(
            &conn,
            &merge(PEER),
            &peer_row(&uid, HERE, 1, true)
        ));
        assert_eq!(
            merge_from(&conn, PEER, vec![peer_row(&uid, HERE, 1, true)]),
            0
        );
        assert_eq!(row(&conn, &uid, NET).unwrap(), None);
    }

    #[test]
    fn a_row_is_accepted_only_from_its_owner() {
        let conn = conn_here();
        let uid = utils::id::new();
        assert!(!accepts(
            &conn,
            &merge("member-c"),
            &peer_row(&uid, PEER, 1, true)
        ));
        let mut forged = peer_row(&uid, PEER, 1, true);
        forged.origin_member = "member-c".into();
        assert!(!accepts(&conn, &merge(PEER), &forged));
        assert!(Merge::current(&conn).is_none(), "no sender, no merge");
        assert_eq!(
            merge_from(&conn, PEER, vec![peer_row(&uid, PEER, 1, true)]),
            1
        );
        assert_eq!(
            row(&conn, &uid, NET)
                .unwrap()
                .unwrap()
                .enrollment
                .owner_member,
            PEER
        );
    }

    #[test]
    fn a_key_that_disagrees_with_its_columns_is_refused() {
        let conn = conn_here();
        let uid = utils::id::new();
        let mut row = peer_row(&uid, PEER, 1, true);
        row.user_network = key(&utils::id::new(), NET);
        assert!(!accepts(&conn, &merge(PEER), &row));
        assert_eq!(merge_from(&conn, PEER, vec![row]), 0);
    }

    #[test]
    fn a_tombstone_cannot_be_used_to_split_ownership() {
        let conn = conn_here();
        let uid = utils::id::new();
        let first = peer_row(&uid, PEER, 1, true);
        assert_eq!(merge_from(&conn, PEER, vec![first.clone()]), 1);
        let tomb = NetworkEnrollmentRow {
            generation: 2,
            active: false,
            updated_at: "2026-11-02T00:00:00Z".into(),
            ..first.clone()
        };
        assert_eq!(merge_from(&conn, PEER, vec![tomb.clone()]), 1);
        let hijack = NetworkEnrollmentRow {
            owner_member: "member-c".into(),
            origin_member: "member-c".into(),
            generation: 9,
            active: true,
            updated_at: "2026-11-09T00:00:00Z".into(),
            ..first.clone()
        };
        assert_eq!(merge_from(&conn, "member-c", vec![hijack]), 0);
        let replayed = NetworkEnrollmentRow {
            updated_at: "2026-11-05T00:00:00Z".into(),
            ..first.clone()
        };
        assert_eq!(
            merge_from(&conn, PEER, vec![replayed]),
            0,
            "older generation"
        );
        let revive = NetworkEnrollmentRow {
            generation: 3,
            active: true,
            updated_at: "2026-11-03T00:00:00Z".into(),
            ..first
        };
        assert_eq!(merge_from(&conn, PEER, vec![revive]), 1);
        let now = row(&conn, &uid, NET).unwrap().unwrap();
        assert!(now.active && now.enrollment.owner_member == PEER && now.generation == 3);
    }

    #[test]
    fn an_owned_row_is_never_overwritten_or_deleted_by_a_peer() {
        let conn = conn_here();
        let uid = utils::id::new();
        put(&conn, &uid, NET, &sample(HERE), "2026-11-06T00:00:00Z").unwrap();
        let mut theirs = exported(&conn, &uid);
        theirs.generation = 99;
        theirs.active = false;
        theirs.updated_at = "2026-11-09T00:00:00Z".into();
        assert_eq!(merge_from(&conn, HERE, vec![theirs.clone()]), 0);
        theirs.owner_member = PEER.into();
        theirs.origin_member = PEER.into();
        assert_eq!(merge_from(&conn, PEER, vec![theirs]), 0);
        assert!(get(&conn, &uid, NET).unwrap().is_some());
        assert!(!no_peer_delete(&conn, &key(&uid, NET)));
    }
}
