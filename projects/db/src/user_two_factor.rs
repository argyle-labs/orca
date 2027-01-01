use std::collections::BTreeSet;

use anyhow::Result;
use contract::risk::Risk;
use contract::step_up::UserTwoFactor;
use rusqlite::{Connection, OptionalExtension, params};
use utils::json::ReplicaJson;

const TOTP_STEPS: &str = "user_totp_steps";
const TOTP_STEP_COLUMNS: &[&str] = &["user_id", "last_step_at"];
const TOTP_STEP_MILLIS: i64 = 30_000;
const MAX_PEER_STEPS_AHEAD: i64 = 3;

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
    merge_at(conn, rows, utils::time::now_millis_since_epoch())
}

fn merge_at(conn: &Connection, mut rows: ReplicaJson, now_ms: i64) -> Result<usize> {
    let latest_plausible = now_ms.saturating_add(MAX_PEER_STEPS_AHEAD * TOTP_STEP_MILLIS);
    if let Some(rows) = rows.as_array_mut() {
        rows.retain(|row| {
            row.get("last_step_at")
                .and_then(ReplicaJson::as_i64)
                .is_some_and(|step_at| step_at <= latest_plausible)
        });
    }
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
    fn the_step_table_migration_carries_legacy_steps_both_ways() {
        let conn = test_conn().unwrap();
        let step_key = "auth.totp_last_step.u1";
        conn.execute_batch(include_str!(
            "../migrations/20270101050100__user_totp_steps.down.sql"
        ))
        .unwrap();
        conn.execute(
            "INSERT INTO settings (key, value) VALUES (?1, '5')",
            params![step_key],
        )
        .unwrap();
        conn.execute_batch(include_str!(
            "../migrations/20270101050100__user_totp_steps.up.sql"
        ))
        .unwrap();
        let step_at: i64 = conn
            .query_row(
                "SELECT last_step_at FROM user_totp_steps WHERE user_id = 'u1'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(step_at, 5 * TOTP_STEP_MILLIS);
        let legacy = |conn: &Connection| -> Option<String> {
            conn.query_row(
                "SELECT value FROM settings WHERE key = ?1",
                params![step_key],
                |r| r.get(0),
            )
            .optional()
            .unwrap()
        };
        assert_eq!(legacy(&conn), None);
        conn.execute_batch(include_str!(
            "../migrations/20270101050100__user_totp_steps.down.sql"
        ))
        .unwrap();
        assert_eq!(legacy(&conn).as_deref(), Some("5"));
    }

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
    fn a_peer_step_more_than_three_steps_ahead_of_the_clock_is_refused() {
        let conn = test_conn().unwrap();
        let (near, far) = (utils::id::new(), utils::id::new());
        let now = 3_000_000;
        let rows = serde_json::json!([
            {"user_id": near, "last_step_at": now + 3 * TOTP_STEP_MILLIS},
            {"user_id": far, "last_step_at": now + 4 * TOTP_STEP_MILLIS},
        ]);
        merge_at(&conn, rows, now).unwrap();
        assert!(!claim_totp_step(&conn, &near, now + 3 * TOTP_STEP_MILLIS).unwrap());
        assert!(claim_totp_step(&conn, &far, now).unwrap());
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
