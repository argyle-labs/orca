use anyhow::{Context, Result};
use rusqlite::{Connection, OptionalExtension, params};

use crate::plan::{PlanState, RolloutPlan};
use crate::policy::RolloutPolicy;
use crate::release::Artifact;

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

const RELEASES_TABLE: &str = "rollout_releases";

const RELEASES_SQL: &str = "CREATE TABLE IF NOT EXISTS rollout_releases (
    artifact TEXT NOT NULL,
    channel TEXT NOT NULL,
    latest TEXT,
    error TEXT,
    checked_at TEXT NOT NULL,
    PRIMARY KEY (artifact, channel)
)";

inventory::submit! {
    macro_runtime::SchemaFragment { name: RELEASES_TABLE, sql: RELEASES_SQL }
}

const PLANS_TABLE: &str = "rollout_plans";

const PLANS_SQL: &str = "CREATE TABLE IF NOT EXISTS rollout_plans (
    id TEXT PRIMARY KEY,
    artifact TEXT NOT NULL,
    channel TEXT NOT NULL,
    version TEXT NOT NULL,
    state TEXT NOT NULL,
    seq INTEGER NOT NULL,
    created_at TEXT NOT NULL,
    policy_revision TEXT NOT NULL,
    plan TEXT NOT NULL,
    UNIQUE (artifact, channel, version, policy_revision)
);
CREATE INDEX IF NOT EXISTS rollout_plans_state ON rollout_plans(state, created_at)";

const CHECKS_TABLE: &str = "rollout_release_checks";

const CHECKS_SQL: &str = "CREATE TABLE IF NOT EXISTS rollout_release_checks (
    artifact TEXT NOT NULL,
    version TEXT NOT NULL,
    rejected INTEGER NOT NULL,
    reason TEXT NOT NULL,
    attempts INTEGER NOT NULL,
    retry_after INTEGER NOT NULL,
    PRIMARY KEY (artifact, version)
)";

inventory::submit! {
    macro_runtime::SchemaFragment { name: CHECKS_TABLE, sql: CHECKS_SQL }
}

const NOTICES_TABLE: &str = "rollout_notices";

const NOTICES_SQL: &str = "CREATE TABLE IF NOT EXISTS rollout_notices (
    key TEXT PRIMARY KEY,
    message TEXT NOT NULL,
    at INTEGER NOT NULL
)";

inventory::submit! {
    macro_runtime::SchemaFragment { name: NOTICES_TABLE, sql: NOTICES_SQL }
}

const NOTICE_REPEAT_SECS: i64 = 24 * 3600;
const CHECK_RETRY_BASE_SECS: i64 = 600;
const CHECK_RETRY_MAX_SECS: i64 = 24 * 3600;

inventory::submit! {
    macro_runtime::SchemaFragment { name: PLANS_TABLE, sql: PLANS_SQL }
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

const AUDIT_TABLE: &str = "rollout_audit";

const AUDIT_SQL: &str = "CREATE TABLE IF NOT EXISTS rollout_audit (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    plan_id TEXT NOT NULL,
    at TEXT NOT NULL,
    entry TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS rollout_audit_plan ON rollout_audit(plan_id, id)";

inventory::submit! {
    macro_runtime::SchemaFragment { name: AUDIT_TABLE, sql: AUDIT_SQL }
}

pub fn record_audit(conn: &Connection, entry: &crate::roll::AuditEntry) -> Result<()> {
    conn.execute(
        "INSERT INTO rollout_audit (plan_id, at, entry) VALUES (?1, ?2, ?3)",
        params![entry.plan_id, entry.at, serde_json::to_string(entry)?],
    )?;
    Ok(())
}

pub fn list_audit(conn: &Connection, plan_id: &str) -> Result<Vec<crate::roll::AuditEntry>> {
    let mut stmt =
        conn.prepare("SELECT entry FROM rollout_audit WHERE plan_id = ?1 ORDER BY id")?;
    let rows = stmt.query_map(params![plan_id], |r| r.get::<_, String>(0))?;
    let mut out = Vec::new();
    for raw in rows {
        out.push(serde_json::from_str(&raw?).context("decode rollout audit entry")?);
    }
    Ok(out)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReleaseWatchRow {
    pub artifact: Artifact,
    pub channel: system::update_state::Channel,
    pub latest: Option<String>,
    pub error: Option<String>,
    pub checked_at: String,
}

pub fn record_release(conn: &Connection, row: &ReleaseWatchRow) -> Result<()> {
    conn.execute(
        "INSERT INTO rollout_releases (artifact, channel, latest, error, checked_at)
         VALUES (?1, ?2, ?3, ?4, ?5)
         ON CONFLICT(artifact, channel) DO UPDATE SET
             latest = excluded.latest,
             error = excluded.error,
             checked_at = excluded.checked_at",
        params![
            row.artifact.key(),
            row.channel.as_marker(),
            row.latest,
            row.error,
            row.checked_at
        ],
    )?;
    Ok(())
}

pub fn list_releases(conn: &Connection) -> Result<Vec<ReleaseWatchRow>> {
    let mut stmt = conn.prepare(
        "SELECT artifact, channel, latest, error, checked_at
         FROM rollout_releases ORDER BY artifact, channel",
    )?;
    let rows = stmt.query_map([], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, Option<String>>(2)?,
            r.get::<_, Option<String>>(3)?,
            r.get::<_, String>(4)?,
        ))
    })?;
    let mut out = Vec::new();
    for row in rows {
        let (artifact, channel, latest, error, checked_at) = row?;
        let (Some(artifact), Some(channel)) = (
            Artifact::parse_key(&artifact),
            system::update_state::Channel::parse(&channel).ok(),
        ) else {
            continue;
        };
        out.push(ReleaseWatchRow {
            artifact,
            channel,
            latest,
            error,
            checked_at,
        });
    }
    Ok(out)
}

#[derive(Debug, Clone)]
pub struct StoredPlan {
    pub plan: RolloutPlan,
    pub seq: i64,
}

pub fn insert_plan(conn: &Connection, plan: &RolloutPlan) -> Result<bool> {
    let inserted = conn.execute(
        "INSERT OR IGNORE INTO rollout_plans
             (id, artifact, channel, version, state, seq, created_at, policy_revision, plan)
         VALUES (?1, ?2, ?3, ?4, ?5, 0, ?6, ?7, ?8)",
        params![
            plan.id.as_str(),
            plan.artifact.key(),
            plan.channel.as_marker(),
            plan.version,
            plan.state.as_str(),
            plan.created_at,
            plan.policy_revision,
            serde_json::to_string(plan)?
        ],
    )?;
    Ok(inserted == 1)
}

pub fn plan_exists(
    conn: &Connection,
    artifact: &Artifact,
    channel: system::update_state::Channel,
    version: &str,
    policy_revision: &str,
) -> Result<bool> {
    Ok(conn
        .query_row(
            "SELECT 1 FROM rollout_plans
             WHERE artifact = ?1 AND channel = ?2 AND version = ?3 AND policy_revision = ?4",
            params![
                artifact.key(),
                channel.as_marker(),
                version,
                policy_revision
            ],
            |_| Ok(()),
        )
        .optional()?
        .is_some())
}

pub fn save_plan(conn: &Connection, stored: &StoredPlan) -> Result<bool> {
    let updated = conn.execute(
        "UPDATE rollout_plans SET state = ?1, plan = ?2, seq = seq + 1
         WHERE id = ?3 AND seq = ?4",
        params![
            stored.plan.state.as_str(),
            serde_json::to_string(&stored.plan)?,
            stored.plan.id.as_str(),
            stored.seq
        ],
    )?;
    Ok(updated == 1)
}

fn decode(raw: &str, seq: i64) -> Result<StoredPlan> {
    Ok(StoredPlan {
        plan: serde_json::from_str(raw).context("decode stored rollout plan")?,
        seq,
    })
}

pub fn get_plan(conn: &Connection, id: &str) -> Result<Option<StoredPlan>> {
    conn.query_row(
        "SELECT plan, seq FROM rollout_plans WHERE id = ?1",
        params![id],
        |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)),
    )
    .optional()?
    .map(|(raw, seq)| decode(&raw, seq))
    .transpose()
}

#[derive(Debug, Clone, Copy)]
pub struct PlanPage<'a> {
    pub states: &'a [PlanState],
    pub limit: usize,
    pub offset: usize,
}

impl PlanPage<'_> {
    #[must_use]
    pub const fn every(states: &[PlanState]) -> PlanPage<'_> {
        PlanPage {
            states,
            limit: usize::MAX,
            offset: 0,
        }
    }
}

fn state_filter(states: &[PlanState]) -> (String, Vec<&'static str>) {
    let wanted: Vec<&'static str> = if states.is_empty() {
        PlanState::ALL.iter().map(|s| s.as_str()).collect()
    } else {
        states.iter().map(|s| s.as_str()).collect()
    };
    let marks = vec!["?"; wanted.len()].join(", ");
    (format!("state IN ({marks})"), wanted)
}

pub fn list_plans(conn: &Connection, page: PlanPage<'_>) -> Result<Vec<StoredPlan>> {
    let (filter, states) = state_filter(page.states);
    let limit = i64::try_from(page.limit).unwrap_or(i64::MAX);
    let offset = i64::try_from(page.offset).unwrap_or(i64::MAX);
    let sql = format!(
        "SELECT plan, seq FROM rollout_plans WHERE {filter}
         ORDER BY created_at DESC, id DESC LIMIT {limit} OFFSET {offset}"
    );
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map(rusqlite::params_from_iter(states), |r| {
        Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?))
    })?;
    rows.map(|row| {
        let (raw, seq) = row?;
        decode(&raw, seq)
    })
    .collect()
}

pub fn count_plans(conn: &Connection, states: &[PlanState]) -> Result<usize> {
    let (filter, states) = state_filter(states);
    let n: i64 = conn.query_row(
        &format!("SELECT COUNT(*) FROM rollout_plans WHERE {filter}"),
        rusqlite::params_from_iter(states),
        |r| r.get(0),
    )?;
    Ok(usize::try_from(n).unwrap_or(0))
}

pub fn prune(conn: &Connection, keep_finished: usize) -> Result<usize> {
    let (filter, states) = state_filter(&[
        PlanState::Completed,
        PlanState::Skipped,
        PlanState::Superseded,
    ]);
    let keep = i64::try_from(keep_finished).unwrap_or(i64::MAX);
    let doomed: Vec<String> = {
        let mut stmt = conn.prepare(&format!(
            "SELECT id FROM rollout_plans WHERE {filter}
             ORDER BY created_at DESC, id DESC LIMIT -1 OFFSET {keep}"
        ))?;
        let rows = stmt.query_map(rusqlite::params_from_iter(states), |r| r.get(0))?;
        rows.collect::<rusqlite::Result<_>>()?
    };
    for id in &doomed {
        conn.execute("DELETE FROM rollout_audit WHERE plan_id = ?1", params![id])?;
        conn.execute("DELETE FROM rollout_plans WHERE id = ?1", params![id])?;
    }
    Ok(doomed.len())
}

pub fn should_notify(conn: &Connection, key: &str, message: &str, now: i64) -> Result<bool> {
    let last = conn
        .query_row(
            "SELECT message, at FROM rollout_notices WHERE key = ?1",
            params![key],
            |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)),
        )
        .optional()?;
    let due = last.is_none_or(|(m, at)| m != message || now - at >= NOTICE_REPEAT_SECS);
    if due {
        conn.execute(
            "INSERT INTO rollout_notices (key, message, at) VALUES (?1, ?2, ?3)
             ON CONFLICT(key) DO UPDATE SET message = excluded.message, at = excluded.at",
            params![key, message, now],
        )?;
    }
    Ok(due)
}

pub fn clear_notice(conn: &Connection, key: &str) -> Result<()> {
    conn.execute("DELETE FROM rollout_notices WHERE key = ?1", params![key])?;
    Ok(())
}

pub fn check_blocked(
    conn: &Connection,
    artifact: &Artifact,
    version: &str,
    now: i64,
) -> Result<Option<String>> {
    let row = conn
        .query_row(
            "SELECT rejected, reason, retry_after FROM rollout_release_checks
             WHERE artifact = ?1 AND version = ?2",
            params![artifact.key(), version],
            |r| {
                Ok((
                    r.get::<_, bool>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, i64>(2)?,
                ))
            },
        )
        .optional()?;
    Ok(row.and_then(|(rejected, reason, retry_after)| {
        (rejected || now < retry_after).then_some(reason)
    }))
}

pub fn record_check_failure(
    conn: &Connection,
    artifact: &Artifact,
    version: &str,
    error: &crate::release::VerifyError,
    now: i64,
) -> Result<()> {
    use crate::release::VerifyError;
    let (rejected, reason) = match error {
        VerifyError::Rejected(why) => (true, why.clone()),
        VerifyError::Unavailable(why) => (false, why.clone()),
    };
    let attempts: i64 = conn
        .query_row(
            "SELECT attempts FROM rollout_release_checks WHERE artifact = ?1 AND version = ?2",
            params![artifact.key(), version],
            |r| r.get(0),
        )
        .optional()?
        .unwrap_or(0)
        + 1;
    let backoff = CHECK_RETRY_BASE_SECS
        .saturating_mul(1_i64 << attempts.clamp(0, 16).saturating_sub(1))
        .min(CHECK_RETRY_MAX_SECS);
    conn.execute(
        "INSERT INTO rollout_release_checks (artifact, version, rejected, reason, attempts, retry_after)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)
         ON CONFLICT(artifact, version) DO UPDATE SET
             rejected = excluded.rejected, reason = excluded.reason,
             attempts = excluded.attempts, retry_after = excluded.retry_after",
        params![artifact.key(), version, rejected, reason, attempts, now + backoff],
    )?;
    Ok(())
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
    fn a_plan_update_needs_the_sequence_it_read() {
        let conn = test_conn();
        let plan = crate::plan::tests::orca_plan();
        assert!(insert_plan(&conn, &plan).unwrap());
        assert!(
            !insert_plan(&conn, &plan).unwrap(),
            "one plan per release and channel"
        );
        assert!(
            plan_exists(
                &conn,
                &plan.artifact,
                plan.channel,
                &plan.version,
                &plan.policy_revision
            )
            .unwrap()
        );
        assert!(!plan_exists(&conn, &plan.artifact, plan.channel, &plan.version, "other").unwrap());
        let mut stored = get_plan(&conn, plan.id.as_str()).unwrap().unwrap();
        let stale = stored.clone();
        stored.plan.state = PlanState::Paused;
        assert!(save_plan(&conn, &stored).unwrap());
        assert!(
            !save_plan(&conn, &stale).unwrap(),
            "a stale writer must not win"
        );
        let back = get_plan(&conn, plan.id.as_str()).unwrap().unwrap();
        assert_eq!(back.plan.state, PlanState::Paused);
        assert_eq!(back.seq, 1);
        assert_eq!(
            list_plans(
                &conn,
                PlanPage {
                    states: &[PlanState::Paused],
                    limit: 10,
                    offset: 0
                }
            )
            .unwrap()
            .len(),
            1
        );
        assert!(
            list_plans(
                &conn,
                PlanPage {
                    states: &[PlanState::Completed],
                    limit: 10,
                    offset: 0
                }
            )
            .unwrap()
            .is_empty()
        );
    }

    #[test]
    fn plans_page_newest_first_and_old_finished_plans_are_pruned() {
        let conn = test_conn();
        let mut ids = Vec::new();
        for i in 0..5 {
            let mut plan = crate::plan::tests::orca_plan();
            plan.version = format!("0.2.9-rc.{i}");
            plan.created_at = format!("2026-01-0{}T00:00:00Z", i + 1);
            plan.state = if i < 4 {
                PlanState::Completed
            } else {
                PlanState::Scheduled
            };
            insert_plan(&conn, &plan).unwrap();
            ids.push(plan.id.to_string());
        }
        let page = list_plans(
            &conn,
            PlanPage {
                states: &[],
                limit: 2,
                offset: 1,
            },
        )
        .unwrap();
        let got: Vec<String> = page.iter().map(|p| p.plan.version.clone()).collect();
        assert_eq!(got, ["0.2.9-rc.3", "0.2.9-rc.2"]);
        assert_eq!(count_plans(&conn, &[PlanState::Completed]).unwrap(), 4);
        assert_eq!(prune(&conn, 2).unwrap(), 2);
        assert_eq!(
            count_plans(&conn, &[]).unwrap(),
            3,
            "the active plan is never pruned"
        );
        assert!(
            get_plan(&conn, &ids[0]).unwrap().is_none(),
            "the oldest finished plan goes first"
        );
    }

    #[test]
    fn a_notice_repeats_only_when_it_changes_or_a_day_passes() {
        let conn = test_conn();
        assert!(should_notify(&conn, "k", "down", 0).unwrap());
        assert!(!should_notify(&conn, "k", "down", 60).unwrap());
        assert!(should_notify(&conn, "k", "worse", 120).unwrap());
        assert!(should_notify(&conn, "k", "worse", 120 + 24 * 3600).unwrap());
        clear_notice(&conn, "k").unwrap();
        assert!(should_notify(&conn, "k", "worse", 130 + 24 * 3600).unwrap());
    }

    #[test]
    fn a_rejected_release_is_remembered_and_a_flaky_one_backs_off() {
        use crate::release::VerifyError;
        let conn = test_conn();
        let a = Artifact::Orca;
        assert!(check_blocked(&conn, &a, "0.3.0", 0).unwrap().is_none());
        record_check_failure(
            &conn,
            &a,
            "0.3.0",
            &VerifyError::Rejected("bad hash".into()),
            0,
        )
        .unwrap();
        assert_eq!(
            check_blocked(&conn, &a, "0.3.0", 10_000_000)
                .unwrap()
                .as_deref(),
            Some("bad hash")
        );
        record_check_failure(
            &conn,
            &a,
            "0.3.1",
            &VerifyError::Unavailable("timeout".into()),
            0,
        )
        .unwrap();
        assert!(check_blocked(&conn, &a, "0.3.1", 599).unwrap().is_some());
        assert!(check_blocked(&conn, &a, "0.3.1", 600).unwrap().is_none());
        record_check_failure(
            &conn,
            &a,
            "0.3.1",
            &VerifyError::Unavailable("timeout".into()),
            600,
        )
        .unwrap();
        assert!(
            check_blocked(&conn, &a, "0.3.1", 600 + 1199)
                .unwrap()
                .is_some(),
            "backoff doubles"
        );
    }

    #[test]
    fn release_watch_rows_upsert_per_artifact_and_channel() {
        let conn = test_conn();
        let mut row = ReleaseWatchRow {
            artifact: Artifact::Orca,
            channel: system::update_state::Channel::Beta,
            latest: Some("0.2.9-rc.1".to_owned()),
            error: None,
            checked_at: "t1".to_owned(),
        };
        record_release(&conn, &row).unwrap();
        row.latest = Some("0.2.9-rc.2".to_owned());
        record_release(&conn, &row).unwrap();
        assert_eq!(list_releases(&conn).unwrap(), vec![row]);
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
