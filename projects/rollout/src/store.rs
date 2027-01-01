use anyhow::{Context, Result};
use db::table::{Json, Tx, Where};

use crate::plan::{PlanState, RolloutPlan};
use crate::policy::RolloutPolicy;
use crate::release::Artifact;
use crate::roll::AuditEntry;

pub use db::table::reading as read;

const POLICY: i64 = 1;
const NOTICE_REPEAT_SECS: i64 = 24 * 3600;
const CHECK_RETRY_BASE_SECS: i64 = 600;
const CHECK_RETRY_MAX_SECS: i64 = 24 * 3600;
const FINISHED: [PlanState; 3] = [
    PlanState::Completed,
    PlanState::Skipped,
    PlanState::Superseded,
];

#[orca::object(table = "rollout_policy")]
#[derive(Debug, Clone)]
struct PolicyRow {
    #[orca(key)]
    id: i64,
    source: String,
    revision: String,
    origin: String,
    applied_at: String,
    applied_by_user_id: String,
    applied_by_username: String,
}

#[orca::object(table = "rollout_releases", key = ["artifact", "channel"])]
#[derive(Debug, Clone)]
struct ReleaseRow {
    artifact: String,
    channel: String,
    latest: Option<String>,
    error: Option<String>,
    checked_at: String,
}

#[orca::object(
    table = "rollout_plans",
    index(name = "rollout_plans_release", columns = ["artifact", "channel", "version", "policy_revision"], unique),
    index(name = "rollout_plans_state", columns = ["state", "created_at"])
)]
#[derive(Debug, Clone)]
struct PlanRow {
    #[orca(key)]
    id: String,
    artifact: String,
    channel: String,
    version: String,
    state: String,
    seq: i64,
    created_at: String,
    policy_revision: String,
    plan: Json<RolloutPlan>,
}

#[orca::object(table = "rollout_release_checks", key = ["artifact", "version"])]
#[derive(Debug, Clone)]
struct CheckRow {
    artifact: String,
    version: String,
    rejected: bool,
    reason: String,
    attempts: i64,
    retry_after: i64,
}

#[orca::object(table = "rollout_notices")]
#[derive(Debug, Clone)]
struct NoticeRow {
    #[orca(key)]
    key: String,
    message: String,
    at: i64,
}

#[orca::object(
    table = "rollout_audit",
    index(name = "rollout_audit_plan", columns = ["plan_id", "id"])
)]
#[derive(Debug, Clone)]
struct AuditRow {
    #[orca(key, auto)]
    id: i64,
    plan_id: String,
    at: String,
    entry: Json<AuditEntry>,
}

const TABLES: &[&str] = &[
    "rollout_policy",
    "rollout_releases",
    "rollout_plans",
    "rollout_release_checks",
    "rollout_notices",
    "rollout_audit",
];

pub fn write<T>(f: impl FnOnce(Tx<'_>) -> Result<T>) -> Result<T> {
    db::table::writing_tables(TABLES, f)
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
    tx: Tx<'_>,
    source: &str,
    origin: &str,
    actor: &PolicyActor,
) -> Result<RolloutPolicy> {
    let policy = RolloutPolicy::parse(source)?;
    tx.upsert(&PolicyRow {
        id: POLICY,
        source: source.to_owned(),
        revision: policy.revision().to_owned(),
        origin: origin.to_owned(),
        applied_at: utils::time::now_rfc3339(),
        applied_by_user_id: actor.user_id.clone(),
        applied_by_username: actor.username.clone(),
    })?;
    Ok(policy)
}

pub fn load_policy(tx: Tx<'_>) -> Result<Option<AppliedPolicy>> {
    let Some(row) = tx.get::<PolicyRow, _>(&POLICY)? else {
        return Ok(None);
    };
    let policy = RolloutPolicy::parse(&row.source)
        .context("the stored rollout policy no longer validates; re-apply it from meerkat")?;
    Ok(Some(AppliedPolicy {
        policy,
        origin: row.origin,
        applied_at: row.applied_at,
        actor: PolicyActor {
            user_id: row.applied_by_user_id,
            username: row.applied_by_username,
        },
    }))
}

pub fn retire_policy(
    tx: Tx<'_>,
    controller: &system::system_id::SystemId,
) -> Result<crate::tools::HandoverOutcome> {
    use crate::tools::HandoverOutcome;
    let Some(held) = tx.get::<PolicyRow, _>(&POLICY)? else {
        return Ok(HandoverOutcome::NotHeld);
    };
    if RolloutPolicy::parse(&held.source).is_ok_and(|p| &p.document().controller == controller) {
        return Ok(HandoverOutcome::Kept);
    }
    tx.delete::<PolicyRow, _>(&POLICY)?;
    Ok(HandoverOutcome::Retired)
}

pub fn record_audit(tx: Tx<'_>, entry: &AuditEntry) -> Result<()> {
    tx.insert(&AuditRow {
        id: 0,
        plan_id: entry.plan_id.clone(),
        at: entry.at.clone(),
        entry: Json(entry.clone()),
    })
}

pub fn list_audit(tx: Tx<'_>, plan_id: &str) -> Result<Vec<AuditEntry>> {
    let mut rows =
        tx.matching::<AuditRow>(&Where::<AuditRow>::new().is(AuditRowColumn::PlanId, plan_id)?)?;
    rows.sort_by_key(|r| r.id);
    Ok(rows.into_iter().map(|r| r.entry.0).collect())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReleaseWatchRow {
    pub artifact: Artifact,
    pub channel: system::update_state::Channel,
    pub latest: Option<String>,
    pub error: Option<String>,
    pub checked_at: String,
}

pub fn record_release(tx: Tx<'_>, row: &ReleaseWatchRow) -> Result<()> {
    tx.upsert(&ReleaseRow {
        artifact: row.artifact.key(),
        channel: row.channel.as_str().to_owned(),
        latest: row.latest.clone(),
        error: row.error.clone(),
        checked_at: row.checked_at.clone(),
    })
}

#[derive(Debug, Clone)]
pub struct StoredPlan {
    pub plan: RolloutPlan,
    pub seq: i64,
}

impl From<PlanRow> for StoredPlan {
    fn from(row: PlanRow) -> Self {
        Self {
            plan: row.plan.0,
            seq: row.seq,
        }
    }
}

pub fn plan_exists(
    tx: Tx<'_>,
    artifact: &Artifact,
    channel: system::update_state::Channel,
    version: &str,
    policy_revision: &str,
) -> Result<bool> {
    let release = Where::<PlanRow>::new()
        .is(PlanRowColumn::Artifact, &artifact.key())?
        .is(PlanRowColumn::Channel, channel.as_str())?
        .is(PlanRowColumn::Version, version)?
        .is(PlanRowColumn::PolicyRevision, policy_revision)?;
    Ok(tx.count::<PlanRow>(&release)? > 0)
}

pub fn insert_plan(tx: Tx<'_>, plan: &RolloutPlan) -> Result<bool> {
    if plan_exists(
        tx,
        &plan.artifact,
        plan.channel,
        &plan.version,
        &plan.policy_revision,
    )? {
        return Ok(false);
    }
    tx.insert_new(&PlanRow {
        id: plan.id.to_string(),
        artifact: plan.artifact.key(),
        channel: plan.channel.as_str().to_owned(),
        version: plan.version.clone(),
        state: plan.state.as_str().to_owned(),
        seq: 0,
        created_at: plan.created_at.clone(),
        policy_revision: plan.policy_revision.clone(),
        plan: Json(plan.clone()),
    })
}

pub fn save_plan(tx: Tx<'_>, stored: &StoredPlan) -> Result<bool> {
    let read = Where::<PlanRow>::new()
        .is(PlanRowColumn::Id, stored.plan.id.as_str())?
        .is(PlanRowColumn::Seq, &stored.seq)?;
    let changes = PlanRowChanges {
        state: Some(stored.plan.state.as_str().to_owned()),
        plan: Some(Json(stored.plan.clone())),
        seq: Some(stored.seq + 1),
        ..PlanRowChanges::default()
    };
    Ok(tx.update_matching::<PlanRow>(&read, &changes)? == 1)
}

pub fn get_plan(tx: Tx<'_>, id: &str) -> Result<Option<StoredPlan>> {
    Ok(tx.get::<PlanRow, _>(id)?.map(StoredPlan::from))
}

pub fn plans_in(tx: Tx<'_>, states: &[PlanState]) -> Result<Vec<StoredPlan>> {
    let mut rows = Vec::new();
    for state in states {
        rows.extend(tx.matching::<PlanRow>(
            &Where::<PlanRow>::new().is(PlanRowColumn::State, state.as_str())?,
        )?);
    }
    rows.sort_by(|a, b| (&b.created_at, &b.id).cmp(&(&a.created_at, &a.id)));
    Ok(rows.into_iter().map(StoredPlan::from).collect())
}

pub fn prune(tx: Tx<'_>, keep_finished: usize) -> Result<usize> {
    let doomed: Vec<StoredPlan> = plans_in(tx, &FINISHED)?
        .into_iter()
        .skip(keep_finished)
        .collect();
    for stored in &doomed {
        let id = stored.plan.id.as_str();
        tx.delete_matching::<AuditRow>(&Where::<AuditRow>::new().is(AuditRowColumn::PlanId, id)?)?;
        tx.delete::<PlanRow, _>(id)?;
    }
    Ok(doomed.len())
}

pub fn should_notify(tx: Tx<'_>, key: &str, message: &str, now: i64) -> Result<bool> {
    let due = tx
        .get::<NoticeRow, _>(key)?
        .is_none_or(|last| last.message != message || now - last.at >= NOTICE_REPEAT_SECS);
    if due {
        tx.upsert(&NoticeRow {
            key: key.to_owned(),
            message: message.to_owned(),
            at: now,
        })?;
    }
    Ok(due)
}

pub fn clear_notice(tx: Tx<'_>, key: &str) -> Result<()> {
    tx.delete::<NoticeRow, _>(key).map(drop)
}

pub fn check_blocked(
    tx: Tx<'_>,
    artifact: &Artifact,
    version: &str,
    now: i64,
) -> Result<Option<String>> {
    Ok(tx
        .get::<CheckRow, _>(&(artifact.key(), version))?
        .and_then(|c| (c.rejected || now < c.retry_after).then_some(c.reason)))
}

pub fn record_check_failure(
    tx: Tx<'_>,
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
    let attempts = tx
        .get::<CheckRow, _>(&(artifact.key(), version))?
        .map_or(0, |c| c.attempts)
        + 1;
    let backoff = CHECK_RETRY_BASE_SECS
        .saturating_mul(1_i64 << attempts.clamp(0, 16).saturating_sub(1))
        .min(CHECK_RETRY_MAX_SECS);
    tx.upsert(&CheckRow {
        artifact: artifact.key(),
        version: version.to_owned(),
        rejected,
        reason,
        attempts,
        retry_after: now + backoff,
    })
}

#[cfg(test)]
pub(crate) fn scratch<T>(f: impl FnOnce() -> T) -> T {
    let dir = tempfile::tempdir().expect("tempdir");
    db::with_thread_db_path(&dir.path().join("orca.db"), f)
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
    fn a_policy_saves_reloads_refuses_invalid_and_retires_for_another_controller() {
        use crate::tools::HandoverOutcome;
        scratch(|| {
            write(|tx| {
                let other: system::system_id::SystemId =
                    "01a2a399-c9ff-7c4f-acc3-6f0aba71b0b7".parse()?;
                let this: system::system_id::SystemId =
                    "01a2a399-c9fa-7eb9-9860-a3fbd13b3c9a".parse()?;
                assert!(save_policy(tx, "controller = \"thor\"", "x", &actor()).is_err());
                assert_eq!(retire_policy(tx, &other)?, HandoverOutcome::NotHeld);
                let saved = save_policy(tx, SOURCE, "meerkat", &actor())?;
                let loaded = load_policy(tx)?.expect("stored");
                assert_eq!(loaded.policy.revision(), saved.revision());
                assert_eq!(loaded.actor, actor());
                assert_eq!(loaded.origin, "meerkat");
                assert_eq!(retire_policy(tx, &this)?, HandoverOutcome::Kept);
                assert_eq!(retire_policy(tx, &other)?, HandoverOutcome::Retired);
                assert!(load_policy(tx)?.is_none());
                Ok(())
            })
            .unwrap();
        });
    }

    fn finished(tx: Tx<'_>, i: u32) -> Result<String> {
        let mut done = crate::plan::tests::orca_plan();
        done.version = format!("0.2.9-rc.{i}");
        done.created_at = format!("2026-01-0{}T00:00:00Z", i + 1);
        done.state = PlanState::Completed;
        insert_plan(tx, &done)?;
        Ok(done.id.to_string())
    }

    #[test]
    fn a_plan_update_needs_the_sequence_it_read_and_old_finished_plans_are_pruned() {
        scratch(|| {
            write(|tx| {
                let plan = crate::plan::tests::orca_plan();
                assert!(insert_plan(tx, &plan)?);
                assert!(!insert_plan(tx, &plan)?, "one plan per release and channel");
                assert!(!plan_exists(
                    tx,
                    &plan.artifact,
                    plan.channel,
                    &plan.version,
                    "other"
                )?);
                let mut stored = get_plan(tx, plan.id.as_str())?.expect("stored");
                let stale = stored.clone();
                stored.plan.state = PlanState::Paused;
                assert!(save_plan(tx, &stored)?);
                assert!(!save_plan(tx, &stale)?, "a stale writer must not win");
                let back = get_plan(tx, plan.id.as_str())?.expect("stored");
                assert_eq!((back.plan.state, back.seq), (PlanState::Paused, 1));
                assert_eq!(plans_in(tx, &[PlanState::Paused])?.len(), 1);

                let oldest = finished(tx, 0)?;
                for i in 1..4 {
                    finished(tx, i)?;
                }
                let newest = plans_in(tx, &[PlanState::Completed])?;
                assert_eq!(newest[0].plan.version, "0.2.9-rc.3");
                assert_eq!(prune(tx, 2)?, 2);
                assert!(
                    get_plan(tx, &oldest)?.is_none(),
                    "the oldest finished plan goes first"
                );
                assert!(
                    get_plan(tx, plan.id.as_str())?.is_some(),
                    "an active plan is never pruned"
                );
                Ok(())
            })
            .unwrap();
        });
    }

    #[test]
    fn a_notice_repeats_only_when_it_changes_or_a_day_passes() {
        scratch(|| {
            write(|tx| {
                assert!(should_notify(tx, "k", "down", 0)?);
                assert!(!should_notify(tx, "k", "down", 60)?);
                assert!(should_notify(tx, "k", "worse", 120)?);
                assert!(should_notify(tx, "k", "worse", 120 + 24 * 3600)?);
                clear_notice(tx, "k")?;
                assert!(should_notify(tx, "k", "worse", 130 + 24 * 3600)?);
                Ok(())
            })
            .unwrap();
        });
    }

    #[test]
    fn a_rejected_release_is_remembered_and_a_flaky_one_backs_off() {
        use crate::release::VerifyError;
        let a = Artifact::Orca;
        let flaky = VerifyError::Unavailable("timeout".into());
        scratch(|| {
            write(|tx| {
                assert!(check_blocked(tx, &a, "0.3.0", 0)?.is_none());
                record_check_failure(
                    tx,
                    &a,
                    "0.3.0",
                    &VerifyError::Rejected("bad hash".into()),
                    0,
                )?;
                assert_eq!(
                    check_blocked(tx, &a, "0.3.0", 10_000_000)?.as_deref(),
                    Some("bad hash")
                );
                record_check_failure(tx, &a, "0.3.1", &flaky, 0)?;
                assert!(check_blocked(tx, &a, "0.3.1", 599)?.is_some());
                assert!(check_blocked(tx, &a, "0.3.1", 600)?.is_none());
                record_check_failure(tx, &a, "0.3.1", &flaky, 600)?;
                assert!(
                    check_blocked(tx, &a, "0.3.1", 600 + 1199)?.is_some(),
                    "backoff doubles"
                );
                Ok(())
            })
            .unwrap();
        });
    }
}
