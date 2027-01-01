use std::collections::BTreeSet;

use anyhow::Result;
use contract::risk::Risk;
use contract::step_up::UserTwoFactor;
use rusqlite::{Connection, OptionalExtension, params};
use utils::json::ReplicaJson;

const TOTP_STEPS: &str = "user_totp_steps";
const TOTP_STEP_COLUMNS: &[&str] = &["user_id", "last_step_at"];

pub fn get(conn: &Connection, user_id: &str) -> Result<UserTwoFactor> {
    let row = conn
        .query_row(
            "SELECT enrolled, step_up_from_risk, step_up_tools FROM user_two_factor
             WHERE user_id = ?1",
            params![user_id],
            |r| {
                Ok((
                    r.get::<_, bool>(0)?,
                    r.get::<_, Option<String>>(1)?,
                    r.get::<_, String>(2)?,
                ))
            },
        )
        .optional()?;
    let Some((enrolled, from_risk, tools)) = row else {
        return Ok(UserTwoFactor::default());
    };
    Ok(UserTwoFactor {
        enrolled,
        step_up_from_risk: from_risk.as_deref().and_then(|r| Risk::parse(r).ok()),
        step_up_tools: serde_json::from_str::<BTreeSet<String>>(&tools)?,
    })
}

pub fn put(conn: &Connection, user_id: &str, setting: &UserTwoFactor) -> Result<()> {
    conn.execute(
        "INSERT INTO user_two_factor (user_id, enrolled, step_up_from_risk, step_up_tools)
         VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT(user_id) DO UPDATE SET
             enrolled          = excluded.enrolled,
             step_up_from_risk = excluded.step_up_from_risk,
             step_up_tools     = excluded.step_up_tools",
        params![
            user_id,
            setting.enrolled,
            setting.step_up_from_risk.map(Risk::as_str),
            serde_json::to_string(&setting.step_up_tools)?,
        ],
    )?;
    Ok(())
}

pub fn claim_totp_step(conn: &Connection, user_id: &str, step_at_millis: i64) -> Result<bool> {
    let claimed = conn.execute(
        "INSERT INTO user_totp_steps (user_id, last_step_at) VALUES (?1, ?2)
         ON CONFLICT(user_id) DO UPDATE SET last_step_at = excluded.last_step_at
         WHERE user_totp_steps.last_step_at < excluded.last_step_at",
        params![user_id, step_at_millis],
    )? == 1;
    if claimed {
        crate::replicate::notify_write(TOTP_STEPS);
    }
    Ok(claimed)
}

fn export(conn: &Connection) -> Result<ReplicaJson> {
    ::replicate::replicate_table::export_table(conn, TOTP_STEPS, TOTP_STEP_COLUMNS, "user_id")
}

fn merge(conn: &Connection, rows: ReplicaJson) -> Result<usize> {
    ::replicate::replicate_table::merge_table(
        conn,
        ::replicate::replicate_table::TableShape {
            table: TOTP_STEPS,
            columns: TOTP_STEP_COLUMNS,
            pk: "user_id",
            lww: "last_step_at",
            peer_writable: &[],
        },
        rows,
    )
}

inventory::submit! {
    ::replicate::ReplicatedRegistration {
        name: TOTP_STEPS,
        export,
        merge,
        keys: &["user_id"],
        peer_delete: None,
        unhashed: &[],
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::test_conn;

    #[test]
    fn missing_row_is_unenrolled_default() {
        let conn = test_conn().unwrap();
        assert_eq!(
            get(&conn, &utils::id::new()).unwrap(),
            UserTwoFactor::default()
        );
    }

    #[test]
    fn put_get_round_trips_and_overwrites() {
        let conn = test_conn().unwrap();
        let uid = utils::id::new();
        let mut s = UserTwoFactor {
            enrolled: true,
            step_up_from_risk: Some(Risk::High),
            step_up_tools: ["garage.bucket_delete".to_owned()].into(),
        };
        put(&conn, &uid, &s).unwrap();
        assert_eq!(get(&conn, &uid).unwrap(), s);
        s.step_up_from_risk = None;
        s.step_up_tools.clear();
        put(&conn, &uid, &s).unwrap();
        assert_eq!(get(&conn, &uid).unwrap(), s);
    }

    #[test]
    fn a_totp_step_is_claimed_once_and_only_forward() {
        let conn = test_conn().unwrap();
        let uid = utils::id::new();
        assert!(claim_totp_step(&conn, &uid, 3_000_000).unwrap());
        assert!(!claim_totp_step(&conn, &uid, 3_000_000).unwrap());
        assert!(!claim_totp_step(&conn, &uid, 2_970_000).unwrap());
        assert!(claim_totp_step(&conn, &uid, 3_030_000).unwrap());
    }

    #[test]
    fn deleting_a_user_deletes_its_totp_step() {
        let conn = test_conn().unwrap();
        let uid = utils::id::new();
        crate::testing::insert_user(&conn, &uid, "alice", "member", "2026-12-31T00:00:00.000Z");
        assert!(claim_totp_step(&conn, &uid, 3_000_000).unwrap());
        conn.execute("DELETE FROM users WHERE id = ?1", params![uid])
            .unwrap();
        let left: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM user_totp_steps WHERE user_id = ?1",
                params![uid],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(left, 0);
    }

    #[test]
    fn a_step_claimed_on_another_member_is_refused_here() {
        let here = test_conn().unwrap();
        let there = test_conn().unwrap();
        let uid = utils::id::new();
        assert!(claim_totp_step(&there, &uid, 3_000_000).unwrap());
        assert_eq!(merge(&here, export(&there).unwrap()).unwrap(), 1);
        assert!(!claim_totp_step(&here, &uid, 3_000_000).unwrap());
        assert!(claim_totp_step(&here, &uid, 3_030_000).unwrap());
        assert_eq!(merge(&here, export(&there).unwrap()).unwrap(), 0);
    }
}
