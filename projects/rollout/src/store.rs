use anyhow::{Context, Result};
use rusqlite::{Connection, OptionalExtension, params};

use crate::policy::RolloutPolicy;

const POLICY_TABLE: &str = "rollout_policy";

const POLICY_SQL: &str = "CREATE TABLE IF NOT EXISTS rollout_policy (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    source TEXT NOT NULL,
    revision TEXT NOT NULL,
    origin TEXT NOT NULL,
    applied_at TEXT NOT NULL,
    applied_by_user_id TEXT NOT NULL,
    applied_by_username TEXT NOT NULL
)";

inventory::submit! {
    macro_runtime::SchemaFragment { name: POLICY_TABLE, sql: POLICY_SQL }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PolicyActor {
    pub user_id: String,
    pub username: String,
}

#[derive(Debug, Clone)]
pub struct AppliedPolicy {
    pub policy: RolloutPolicy,
    pub origin: String,
    pub applied_at: String,
    pub actor: PolicyActor,
}

pub fn save_policy(
    conn: &Connection,
    source: &str,
    origin: &str,
    actor: &PolicyActor,
) -> Result<RolloutPolicy> {
    let policy = RolloutPolicy::parse(source)?;
    conn.execute(
        "INSERT INTO rollout_policy
             (id, source, revision, origin, applied_at, applied_by_user_id, applied_by_username)
         VALUES (1, ?1, ?2, ?3, ?4, ?5, ?6)
         ON CONFLICT(id) DO UPDATE SET
             source = excluded.source,
             revision = excluded.revision,
             origin = excluded.origin,
             applied_at = excluded.applied_at,
             applied_by_user_id = excluded.applied_by_user_id,
             applied_by_username = excluded.applied_by_username",
        params![
            source,
            policy.revision(),
            origin,
            utils::time::now_rfc3339(),
            actor.user_id,
            actor.username
        ],
    )?;
    Ok(policy)
}

pub fn load_policy(conn: &Connection) -> Result<Option<AppliedPolicy>> {
    let row = conn
        .query_row(
            "SELECT source, origin, applied_at, applied_by_user_id, applied_by_username
             FROM rollout_policy WHERE id = 1",
            [],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    PolicyActor {
                        user_id: r.get(3)?,
                        username: r.get(4)?,
                    },
                ))
            },
        )
        .optional()?;
    let Some((source, origin, applied_at, actor)) = row else {
        return Ok(None);
    };
    let policy = RolloutPolicy::parse(&source)
        .context("the stored rollout policy no longer validates; re-apply it from meerkat")?;
    Ok(Some(AppliedPolicy {
        policy,
        origin,
        applied_at,
        actor,
    }))
}

pub fn retire_policy(
    conn: &Connection,
    controller: &system::system_id::SystemId,
) -> Result<crate::tools::HandoverOutcome> {
    use crate::tools::HandoverOutcome;
    let held = conn
        .query_row("SELECT source FROM rollout_policy WHERE id = 1", [], |r| {
            r.get::<_, String>(0)
        })
        .optional()?;
    let Some(source) = held else {
        return Ok(HandoverOutcome::NotHeld);
    };
    let names_controller =
        RolloutPolicy::parse(&source).is_ok_and(|p| &p.document().controller == controller);
    if names_controller {
        return Ok(HandoverOutcome::Kept);
    }
    conn.execute("DELETE FROM rollout_policy WHERE id = 1", [])?;
    Ok(HandoverOutcome::Retired)
}

#[cfg(test)]
pub(crate) fn test_conn() -> Connection {
    let conn = Connection::open_in_memory().expect("in-memory db");
    for fragment in inventory::iter::<macro_runtime::SchemaFragment> {
        if fragment.name.starts_with("rollout_") {
            conn.execute_batch(fragment.sql).expect("rollout schema");
        }
    }
    conn
}

#[cfg(test)]
mod tests {
    use super::*;

    const SOURCE: &str = r#"controller = "01a2a399-c9fa-7eb9-9860-a3fbd13b3c9a""#;

    fn actor() -> PolicyActor {
        PolicyActor {
            user_id: "u-1".to_owned(),
            username: "ann".to_owned(),
        }
    }

    #[test]
    fn a_saved_policy_reloads_with_its_actor_and_revision() {
        let conn = test_conn();
        assert!(load_policy(&conn).unwrap().is_none());
        let saved = save_policy(&conn, SOURCE, "meerkat", &actor()).unwrap();
        let loaded = load_policy(&conn).unwrap().unwrap();
        assert_eq!(loaded.policy.revision(), saved.revision());
        assert_eq!(loaded.actor, actor());
        assert_eq!(loaded.origin, "meerkat");
    }

    #[test]
    fn a_former_controller_retires_its_policy() {
        let conn = test_conn();
        let other: system::system_id::SystemId =
            "01a2a399-c9ff-7c4f-acc3-6f0aba71b0b7".parse().unwrap();
        let this: system::system_id::SystemId =
            "01a2a399-c9fa-7eb9-9860-a3fbd13b3c9a".parse().unwrap();
        assert_eq!(
            retire_policy(&conn, &other).unwrap(),
            crate::tools::HandoverOutcome::NotHeld
        );
        save_policy(&conn, SOURCE, "meerkat", &actor()).unwrap();
        assert_eq!(
            retire_policy(&conn, &this).unwrap(),
            crate::tools::HandoverOutcome::Kept
        );
        assert_eq!(
            retire_policy(&conn, &other).unwrap(),
            crate::tools::HandoverOutcome::Retired
        );
        assert!(load_policy(&conn).unwrap().is_none());
    }

    #[test]
    fn an_invalid_policy_is_never_stored() {
        let conn = test_conn();
        assert!(save_policy(&conn, "controller = \"thor\"", "x", &actor()).is_err());
        assert!(load_policy(&conn).unwrap().is_none());
    }
}
