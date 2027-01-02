use std::collections::BTreeSet;

use anyhow::Result;
use contract::risk::Risk;
use contract::step_up::UserTwoFactor;
use rusqlite::{Connection, OptionalExtension, params};

use crate::consistent::{Consistent, WriteOutcome};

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

const TOTP_STEP_MILLIS: i64 = 30_000;
const STEPS_AHEAD: i64 = 3;

#[orca::object(
    no_schema,
    eq,
    verbatim,
    replicate(crate = ::orca, tier = "consistent", table = "user_totp_steps", pk = "user_id", mutable = "last_step_at", verify = steps_forward, admit = near_the_clock, delete = "append_only")
)]
#[derive(orca::SqlRow)]
#[sql(table = "user_totp_steps", key = "user_id")]
pub struct TotpStep {
    pub user_id: String,
    pub last_step_at: i64,
}

fn steps_forward(_: &Connection, before: Option<&TotpStep>, row: &TotpStep) -> bool {
    before.is_none_or(|before| row.last_step_at > before.last_step_at)
}

fn near_the_clock(_: &Connection, row: &TotpStep) -> Result<(), String> {
    let limit = utils::time::now_millis_since_epoch() + STEPS_AHEAD * TOTP_STEP_MILLIS;
    if row.last_step_at > limit {
        return Err(format!(
            "step {} is ahead of the clock (limit {limit})",
            row.last_step_at
        ));
    }
    Ok(())
}

pub fn claim_totp_step(user_id: &str, step_at_millis: i64) -> Result<bool> {
    let step = TotpStep {
        user_id: user_id.to_owned(),
        last_step_at: step_at_millis,
    };
    Ok(Consistent::<TotpStep>::upsert(&step)? == WriteOutcome::Applied)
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

    fn in_solo_db(test: impl FnOnce(&std::path::Path)) {
        crate::consistent::testing::solo();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("orca.db");
        drop(crate::open_unencrypted(&path).unwrap());
        crate::with_thread_db_path(&path, || test(&path));
    }

    #[test]
    fn a_totp_step_is_claimed_once_and_only_forward() {
        in_solo_db(|_| {
            let uid = utils::id::new();
            assert!(claim_totp_step(&uid, 3_000_000).unwrap());
            assert!(!claim_totp_step(&uid, 3_000_000).unwrap());
            assert!(!claim_totp_step(&uid, 2_970_000).unwrap());
            assert!(claim_totp_step(&uid, 3_030_000).unwrap());
        });
    }

    #[test]
    fn deleting_a_user_deletes_its_totp_step() {
        in_solo_db(|path| {
            let uid = utils::id::new();
            let conn = crate::open_unencrypted(path).unwrap();
            crate::testing::insert_user(&conn, &uid, "alice", "member", "2026-12-31T00:00:00.000Z");
            assert!(claim_totp_step(&uid, 3_000_000).unwrap());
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
        });
    }

    #[test]
    fn the_leader_refuses_a_step_past_its_clock_and_a_partial_update() {
        let conn = test_conn().unwrap();
        let tables = crate::consistent::ConsistentTables::registered();
        let claim = |at: i64| {
            crate::consistent::TableOp::upsert(&TotpStep {
                user_id: "u1".to_owned(),
                last_step_at: at,
            })
            .unwrap()
        };
        let now = utils::time::now_millis_since_epoch();
        assert!(
            tables
                .validate(&conn, &claim(now + STEPS_AHEAD * TOTP_STEP_MILLIS - 1_000))
                .is_ok()
        );
        assert!(
            tables
                .validate(&conn, &claim(now + (STEPS_AHEAD + 1) * TOTP_STEP_MILLIS))
                .is_err()
        );
        let partial = crate::consistent::TableOp::update(&TotpStep {
            user_id: "u1".to_owned(),
            last_step_at: now,
        })
        .unwrap();
        assert!(tables.validate(&conn, &partial).is_err());
    }
}
