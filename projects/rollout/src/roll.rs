use std::sync::Arc;
use std::time::Duration;

use anyhow::Result;
use system::system_id::SystemId;

use system_lifecycle::fleet_update::{FleetLock, GateTiming};
use system_lifecycle::target_roll::{RollRequest, RollResult};

use crate::fleet::{MeshFleet, Roller};
use crate::machine::{AuditAction, RingOutcome, settle};
use crate::plan::{PlanState, PlanTarget, RollTargetStatus, RolloutPlan};
use crate::policy::UpdateMode;
use crate::release::Artifact;
use crate::store::{self, StoredPlan};
use crate::watch::{controller, current_authority, notify};

const ROLL_INTERVAL: Duration = Duration::from_mins(1);
const ROLL_DELAY: Duration = Duration::from_mins(2);
const SAVE_ATTEMPTS: usize = 5;

#[orca::object(copy, eq, rename_all = "snake_case")]
pub enum AuditOutcome {
    Ok,
    Failed,
}

#[orca::object(
    eq,
    description = "One audited rollout step: the release, the policy revision, who it acted as, and the result for one system."
)]
pub struct AuditEntry {
    pub at: String,
    pub plan_id: String,
    pub artifact: Artifact,
    pub version: String,
    pub policy_revision: String,
    #[orca(description = "The operator whose authority the step ran with.")]
    pub actor: String,
    pub action: AuditAction,
    pub outcome: AuditOutcome,
    #[orca(optional)]
    pub system_id: Option<SystemId>,
    #[orca(optional)]
    pub host: Option<String>,
    #[orca(optional)]
    pub detail: Option<String>,
}

impl AuditEntry {
    #[must_use]
    pub fn for_plan(
        plan: &RolloutPlan,
        actor: &str,
        action: AuditAction,
        outcome: AuditOutcome,
    ) -> Self {
        Self {
            at: utils::time::now_rfc3339(),
            plan_id: plan.id.to_string(),
            artifact: plan.artifact.clone(),
            version: plan.version.clone(),
            policy_revision: plan.policy_revision.clone(),
            actor: actor.to_owned(),
            action,
            outcome,
            system_id: None,
            host: None,
            detail: None,
        }
    }

    #[must_use]
    pub fn on(mut self, target: &PlanTarget, detail: Option<String>) -> Self {
        self.system_id = Some(target.system_id.clone());
        self.host = Some(target.host.clone());
        self.detail = detail;
        self
    }
}

pub trait PlanBook: Send + Sync {
    fn load(&self, id: &str) -> Result<Option<StoredPlan>>;
    fn save(&self, stored: &StoredPlan) -> Result<bool>;
    fn audit(&self, entry: &AuditEntry) -> Result<()>;
}

#[derive(Debug, Clone, Copy)]
pub struct DbBook;

impl PlanBook for DbBook {
    fn load(&self, id: &str) -> Result<Option<StoredPlan>> {
        store::read(|tx| store::get_plan(tx, id))
    }

    fn save(&self, stored: &StoredPlan) -> Result<bool> {
        store::write(|tx| store::save_plan(tx, stored))
    }

    fn audit(&self, entry: &AuditEntry) -> Result<()> {
        store::write(|tx| store::record_audit(tx, entry))
    }
}

pub trait RollGuard: Send + Sync {
    fn now(&self) -> i64;
    fn authority(&self) -> Result<(), String>;
    fn mode(&self, artifact: &Artifact, system: &SystemId) -> UpdateMode;
    fn heartbeat(&self);
}

pub fn update_plan(
    book: &dyn PlanBook,
    id: &str,
    mut change: impl FnMut(&mut RolloutPlan) -> bool,
) -> Result<Option<RolloutPlan>> {
    for _ in 0..SAVE_ATTEMPTS {
        let Some(mut stored) = book.load(id)? else {
            return Ok(None);
        };
        if !change(&mut stored.plan) {
            return Ok(None);
        }
        if book.save(&stored)? {
            return Ok(Some(stored.plan));
        }
    }
    anyhow::bail!("rollout plan {id} kept changing underneath the executor")
}

fn set_target(
    plan: &mut RolloutPlan,
    system: &SystemId,
    status: RollTargetStatus,
    reason: Option<&str>,
    now: i64,
) {
    let now = utils::time::Timestamp::from_unix_seconds(now).unwrap_or_else(utils::time::now);
    for target in plan
        .rings
        .iter_mut()
        .flat_map(|r| r.targets.iter_mut())
        .filter(|t| &t.system_id == system)
    {
        target.status = status;
        target.reason = reason.map(str::to_owned);
        target.updated_at = Some(now);
    }
}

#[derive(Clone, Copy)]
pub struct Executor<'a> {
    pub book: &'a dyn PlanBook,
    pub roller: &'a dyn Roller,
    pub guard: &'a dyn RollGuard,
    pub actor: &'a str,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Advance {
    Idle,
    Restarting,
    AuthorityLost(String),
    Settled(Box<RolloutPlan>, RingOutcome),
}

impl std::fmt::Debug for Executor<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Executor")
            .field("actor", &self.actor)
            .finish_non_exhaustive()
    }
}

fn outcome_status(
    result: &RollResult,
) -> (RollTargetStatus, Option<&str>, AuditAction, AuditOutcome) {
    match result {
        RollResult::Healthy => (
            RollTargetStatus::Healthy,
            None,
            AuditAction::HealthGate,
            AuditOutcome::Ok,
        ),
        RollResult::Restarting => (
            RollTargetStatus::Applying,
            None,
            AuditAction::Apply,
            AuditOutcome::Ok,
        ),
        RollResult::Refused(why) => (
            RollTargetStatus::Withdrawn,
            Some(why),
            AuditAction::Apply,
            AuditOutcome::Failed,
        ),
        RollResult::Failed(why) => (
            RollTargetStatus::Failed,
            Some(why),
            AuditAction::Apply,
            AuditOutcome::Failed,
        ),
        RollResult::RolledBack(why) => (
            RollTargetStatus::RolledBack,
            Some(why),
            AuditAction::Rollback,
            AuditOutcome::Ok,
        ),
        RollResult::RollbackFailed(why) => (
            RollTargetStatus::RollbackFailed,
            Some(why),
            AuditAction::Rollback,
            AuditOutcome::Failed,
        ),
    }
}

impl Executor<'_> {
    fn audit(&self, plan: &RolloutPlan, entry: &AuditEntry) {
        if let Err(e) = self.book.audit(entry) {
            tracing::warn!(plan = %plan.id, error = %format!("{e:#}"), "rollout audit not written");
        }
    }

    fn mark(
        &self,
        id: &str,
        system: &SystemId,
        status: RollTargetStatus,
        reason: Option<&str>,
    ) -> Result<()> {
        let now = self.guard.now();
        update_plan(self.book, id, |plan| {
            set_target(plan, system, status, reason, now);
            true
        })?;
        Ok(())
    }

    fn record(
        &self,
        plan: &RolloutPlan,
        target: &PlanTarget,
        result: &RollResult,
    ) -> Result<RollTargetStatus> {
        let (status, reason, action, outcome) = outcome_status(result);
        let entry = AuditEntry::for_plan(plan, self.actor, action, outcome);
        self.audit(plan, &entry.on(target, reason.map(str::to_owned)));
        self.mark(plan.id.as_str(), &target.system_id, status, reason)?;
        Ok(status)
    }

    #[must_use]
    pub fn eligible(&self, plan: &RolloutPlan) -> Vec<PlanTarget> {
        let now = self.guard.now();
        let Some(index) = plan.current_ring() else {
            return Vec::new();
        };
        let Some(ring) = plan.rings.get(index) else {
            return Vec::new();
        };
        if !plan.soaked(index, now) {
            return Vec::new();
        }
        ring.targets
            .iter()
            .filter(|t| t.status == RollTargetStatus::Pending)
            .filter(|t| plan.forced || t.window.contains(now))
            .cloned()
            .collect()
    }

    fn still_rolling(&self, id: &str) -> Result<Option<RolloutPlan>> {
        Ok(self
            .book
            .load(id)?
            .map(|s| s.plan)
            .filter(|p| p.state == PlanState::Rolling))
    }

    async fn roll_target(
        &self,
        plan: &RolloutPlan,
        target: &PlanTarget,
    ) -> Result<RollTargetStatus> {
        let mode = self.guard.mode(&plan.artifact, &target.system_id);
        if mode != UpdateMode::Auto {
            let why = format!(
                "the current policy makes it {}",
                format!("{mode:?}").to_lowercase()
            );
            return self.record(plan, target, &RollResult::Refused(why));
        }
        self.mark(
            plan.id.as_str(),
            &target.system_id,
            RollTargetStatus::Applying,
            None,
        )?;
        let request = RollRequest {
            version: &plan.version,
            digests: &plan.verification.digests,
            from: target.from.as_deref(),
        };
        let result = self
            .roller
            .roll(&target.system_id, &plan.artifact, request)
            .await;
        self.record(plan, target, &result)
    }

    fn pause_for_authority(&self, id: &str, why: String) -> Result<Advance> {
        update_plan(self.book, id, |plan| {
            if plan.state != PlanState::Rolling {
                return false;
            }
            plan.state = PlanState::Scheduled;
            true
        })?;
        Ok(Advance::AuthorityLost(why))
    }

    pub async fn advance(&self, id: &str) -> Result<Advance> {
        let Some(stored) = self.book.load(id)? else {
            return Ok(Advance::Idle);
        };
        if stored.plan.state != PlanState::Scheduled || self.eligible(&stored.plan).is_empty() {
            return Ok(Advance::Idle);
        }
        if let Err(why) = self.guard.authority() {
            return Ok(Advance::AuthorityLost(why));
        }
        let started = update_plan(self.book, id, |plan| {
            if plan.state != PlanState::Scheduled {
                return false;
            }
            plan.state = PlanState::Rolling;
            plan.updated_at = utils::time::now();
            true
        })?;
        let Some(started) = started else {
            return Ok(Advance::Idle);
        };
        let ring = started.current_ring();
        loop {
            let Some(plan) = self.still_rolling(id)? else {
                break;
            };
            if plan.current_ring() != ring {
                break;
            }
            let Some(target) = self.eligible(&plan).into_iter().next() else {
                break;
            };
            if let Err(why) = self.guard.authority() {
                return self.pause_for_authority(id, why);
            }
            self.guard.heartbeat();
            let status = self.roll_target(&plan, &target).await?;
            if status == RollTargetStatus::Applying {
                return Ok(Advance::Restarting);
            }
            if status.is_failure() {
                break;
            }
        }
        self.finish(id)
    }

    pub async fn recover(&self, id: &str) -> Result<Advance> {
        let Some(stored) = self.book.load(id)? else {
            return Ok(Advance::Idle);
        };
        let plan = stored.plan;
        let applying: Vec<PlanTarget> = plan
            .targets()
            .filter(|t| t.status == RollTargetStatus::Applying)
            .cloned()
            .collect();
        if applying.is_empty() && plan.state != PlanState::Rolling {
            return Ok(Advance::Idle);
        }
        for target in &applying {
            let confirmed = if self.roller.is_local(&target.system_id) {
                match self.roller.current(&target.system_id, &plan.artifact).await {
                    Ok(Some(v))
                        if v.trim_start_matches('v') == plan.version.trim_start_matches('v') =>
                    {
                        Ok(())
                    }
                    Ok(v) => Err(format!(
                        "after the restart it runs {}",
                        v.as_deref().unwrap_or("nothing")
                    )),
                    Err(e) => Err(e),
                }
            } else {
                self.roller
                    .confirm(
                        &target.system_id,
                        &plan.artifact,
                        &plan.version,
                        GateTiming::RECOVERY,
                    )
                    .await
            };
            let result = match confirmed {
                Ok(()) => RollResult::Healthy,
                Err(e) => {
                    self.roller
                        .restore(
                            &target.system_id,
                            &plan.artifact,
                            target.from.as_deref(),
                            format!("health gate failed after an interrupted roll: {e}"),
                        )
                        .await
                }
            };
            self.record(&plan, target, &result)?;
        }
        self.finish(id)
    }

    fn finish(&self, id: &str) -> Result<Advance> {
        let mut outcome = RingOutcome::Waiting;
        let settled = update_plan(self.book, id, |plan| {
            if plan.state.is_terminal() || plan.state == PlanState::Halted {
                return false;
            }
            outcome = settle(plan);
            true
        })?;
        let Some(plan) = settled else {
            return Ok(Advance::Idle);
        };
        let action = match outcome {
            RingOutcome::Halted => Some((AuditAction::Halted, AuditOutcome::Failed)),
            RingOutcome::Advanced if plan.state == PlanState::Completed => {
                Some((AuditAction::Completed, AuditOutcome::Ok))
            }
            RingOutcome::Advanced | RingOutcome::Waiting => None,
        };
        if let Some((action, result)) = action {
            let mut entry = AuditEntry::for_plan(&plan, self.actor, action, result);
            entry.detail.clone_from(&plan.halt_reason);
            self.audit(&plan, &entry);
        }
        Ok(Advance::Settled(Box::new(plan), outcome))
    }
}

fn is_orca(plan: &RolloutPlan) -> bool {
    plan.artifact == Artifact::Orca
}

#[must_use]
pub fn next_plans(plans: &[StoredPlan], ready: impl Fn(&RolloutPlan) -> bool) -> Vec<String> {
    let daemons_in_flight = plans.iter().any(|p| {
        is_orca(&p.plan)
            && (p.plan.state == PlanState::Rolling
                || (p.plan.state == PlanState::Scheduled && ready(&p.plan)))
    });
    let mut queue: Vec<&StoredPlan> = plans
        .iter()
        .filter(|p| p.plan.state == PlanState::Scheduled && ready(&p.plan))
        .filter(|p| is_orca(&p.plan) || !daemons_in_flight)
        .collect();
    queue.sort_by(|a, b| {
        (!is_orca(&a.plan), &a.plan.created_at).cmp(&(!is_orca(&b.plan), &b.plan.created_at))
    });
    queue.into_iter().map(|p| p.plan.id.to_string()).collect()
}

async fn announce(advance: &Advance) {
    match advance {
        Advance::Settled(plan, RingOutcome::Halted) => {
            notify(
                notifications::Severity::Error,
                format!("rollout halted: {} {}", plan.artifact.label(), plan.version),
                plan.halt_reason.clone().unwrap_or_default(),
            )
            .await;
        }
        Advance::Settled(plan, RingOutcome::Advanced) if plan.state == PlanState::Completed => {
            notify(
                notifications::Severity::Info,
                format!(
                    "rollout complete: {} {}",
                    plan.artifact.label(),
                    plan.version
                ),
                format!("{} systems updated", plan.count(RollTargetStatus::Healthy)),
            )
            .await;
        }
        Advance::AuthorityLost(why) => {
            crate::watch::notify_once(
                "authority",
                notifications::Severity::Error,
                "rollout stopped: no authority".to_owned(),
                why.clone(),
            )
            .await;
        }
        Advance::Settled(..) | Advance::Idle | Advance::Restarting => {}
    }
}

struct LiveGuard {
    lock: Option<FleetLock>,
}

impl RollGuard for LiveGuard {
    fn now(&self) -> i64 {
        utils::time::now().unix_seconds()
    }

    fn authority(&self) -> Result<(), String> {
        current_authority().map(|_| ())
    }

    fn mode(&self, artifact: &Artifact, system: &SystemId) -> UpdateMode {
        match current_authority() {
            Ok(Some((policy, _))) => policy.mode_for(artifact.plugin_name(), system),
            Ok(None) | Err(_) => UpdateMode::Manual,
        }
    }

    fn heartbeat(&self) {
        if let Some(lock) = &self.lock {
            lock.renew();
        }
    }
}

fn active_plans() -> Result<Vec<StoredPlan>> {
    store::read(|tx| {
        store::plans_in(
            tx,
            &[
                PlanState::Rolling,
                PlanState::Scheduled,
                PlanState::Paused,
                PlanState::Halted,
            ],
        )
    })
}

async fn roll_tick(base: Arc<contract::ToolCtx>) -> Result<()> {
    let Some(session) = controller(&base).await else {
        return Ok(());
    };
    let fleet = MeshFleet::new(session.ctx.clone());
    let plans = active_plans()?;
    let probe = LiveGuard { lock: None };
    let probe_exec = Executor {
        book: &DbBook,
        roller: &fleet,
        guard: &probe,
        actor: &session.actor,
    };
    let interrupted: Vec<String> = plans
        .iter()
        .filter(|p| {
            p.plan.state == PlanState::Rolling
                || p.plan
                    .targets()
                    .any(|t| t.status == RollTargetStatus::Applying)
        })
        .map(|p| p.plan.id.to_string())
        .collect();
    let ready = |plan: &RolloutPlan| !probe_exec.eligible(plan).is_empty();
    if interrupted.is_empty() && next_plans(&plans, ready).is_empty() {
        return Ok(());
    }
    let lock = match system_lifecycle::fleet_update::acquire_fleet_lock(false, &utils::time::now())
    {
        Ok(lock) => lock,
        Err(refusal) => {
            tracing::info!("rollout waits: {refusal}");
            return Ok(());
        }
    };
    let guard = LiveGuard { lock };
    let exec = Executor {
        guard: &guard,
        ..probe_exec
    };
    for id in &interrupted {
        let advance = exec.recover(id).await?;
        announce(&advance).await;
    }
    let plans = active_plans()?;
    let ready = |plan: &RolloutPlan| !exec.eligible(plan).is_empty();
    if let Some(id) = next_plans(&plans, ready).first() {
        let advance = exec.advance(id).await?;
        announce(&advance).await;
    }
    Ok(())
}

pub fn spawn(base: Arc<contract::ToolCtx>) {
    drop(system::periodic::spawn(
        system::periodic::PeriodicSpec {
            name: "rollout.roll",
            initial_delay: ROLL_DELAY,
            interval: ROLL_INTERVAL,
            record: system::periodic::Record::Every,
        },
        system::periodic::boxed(move || roll_tick(Arc::clone(&base))),
    ));
}

#[cfg(test)]
mod tests {
    use std::collections::{HashMap, VecDeque};
    use std::sync::Mutex;

    use super::*;
    use crate::machine::{ControlAction, apply_control};
    use crate::plan::tests::{CONTROLLER, MEDIA, NAS, orca_plan};
    use system::update::AssetDigest;
    use system_lifecycle::target_roll::TargetOps;

    struct MemBook {
        held: Mutex<(StoredPlan, Vec<AuditEntry>)>,
    }

    impl MemBook {
        fn with(plan: &RolloutPlan) -> Self {
            Self {
                held: Mutex::new((
                    StoredPlan {
                        plan: plan.clone(),
                        seq: 0,
                    },
                    Vec::new(),
                )),
            }
        }

        fn plan(&self, id: &str) -> RolloutPlan {
            self.load(id).unwrap().unwrap().plan
        }

        fn change(&self, id: &str, f: impl FnMut(&mut RolloutPlan) -> bool) {
            update_plan(self, id, f).unwrap();
        }

        fn actions(&self, id: &str) -> Vec<(AuditAction, AuditOutcome)> {
            self.held
                .lock()
                .unwrap()
                .1
                .iter()
                .filter(|e| e.plan_id == id)
                .map(|e| (e.action, e.outcome))
                .collect()
        }
    }

    impl PlanBook for MemBook {
        fn load(&self, id: &str) -> Result<Option<StoredPlan>> {
            let held = self.held.lock().unwrap();
            Ok((held.0.plan.id.as_str() == id).then(|| held.0.clone()))
        }

        fn save(&self, stored: &StoredPlan) -> Result<bool> {
            let mut held = self.held.lock().unwrap();
            if held.0.plan.id != stored.plan.id || held.0.seq != stored.seq {
                return Ok(false);
            }
            held.0 = StoredPlan {
                plan: stored.plan.clone(),
                seq: stored.seq + 1,
            };
            drop(held);
            Ok(true)
        }

        fn audit(&self, entry: &AuditEntry) -> Result<()> {
            self.held.lock().unwrap().1.push(entry.clone());
            Ok(())
        }
    }

    #[derive(Clone, Copy)]
    enum Probe {
        Reports(&'static str),
        Error(&'static str),
    }

    #[derive(Default)]
    struct FakeFleet {
        versions: Mutex<HashMap<String, String>>,
        broken: Vec<(String, String)>,
        probes: Mutex<HashMap<String, VecDeque<Probe>>>,
        calls: Mutex<Vec<String>>,
    }

    impl FakeFleet {
        fn on(versions: &[(&str, &str)]) -> Self {
            Self {
                versions: Mutex::new(
                    versions
                        .iter()
                        .map(|(s, v)| ((*s).to_owned(), (*v).to_owned()))
                        .collect(),
                ),
                ..Self::default()
            }
        }

        fn script(&self, system: &str, probes: &[Probe]) {
            self.probes
                .lock()
                .unwrap()
                .insert(system.to_owned(), probes.iter().copied().collect());
        }

        fn calls(&self) -> Vec<String> {
            self.calls.lock().unwrap().clone()
        }
    }

    struct FakeOps<'a> {
        fleet: &'a FakeFleet,
        system: String,
    }

    #[async_trait::async_trait]
    impl TargetOps for FakeOps<'_> {
        fn is_local(&self) -> bool {
            self.system == CONTROLLER
        }

        async fn current(&self) -> Result<Option<String>, String> {
            Ok(self
                .fleet
                .versions
                .lock()
                .unwrap()
                .get(&self.system)
                .cloned())
        }

        async fn apply(&self, version: &str, digests: &[AssetDigest]) -> Result<(), String> {
            self.fleet.calls.lock().unwrap().push(format!(
                "apply {} {version} pinned={}",
                self.system,
                digests.len()
            ));
            if self
                .fleet
                .broken
                .iter()
                .any(|(s, v)| s == &self.system && v == version)
            {
                return Err(format!("release {version} is gone"));
            }
            self.fleet
                .versions
                .lock()
                .unwrap()
                .insert(self.system.clone(), version.to_owned());
            Ok(())
        }

        async fn confirm(&self, version: &str, timing: GateTiming) -> Result<(), String> {
            self.fleet
                .calls
                .lock()
                .unwrap()
                .push(format!("gate {} {version}", self.system));
            let mut streak = 0;
            for _ in 0..timing.stable.saturating_add(4) {
                let scripted = self
                    .fleet
                    .probes
                    .lock()
                    .unwrap()
                    .get_mut(&self.system)
                    .and_then(VecDeque::pop_front);
                let reading = match scripted {
                    Some(Probe::Reports(v)) => Ok(v.to_owned()),
                    Some(Probe::Error(e)) => Err(e.to_owned()),
                    None => self
                        .fleet
                        .versions
                        .lock()
                        .unwrap()
                        .get(&self.system)
                        .cloned()
                        .ok_or_else(|| "unknown".to_owned()),
                };
                match reading {
                    Ok(v) if v == version => {
                        streak += 1;
                        if streak >= timing.stable {
                            return Ok(());
                        }
                    }
                    _ => streak = 0,
                }
            }
            Err(format!("{} never held {version}", self.system))
        }
    }

    #[async_trait::async_trait]
    impl Roller for FakeFleet {
        fn is_local(&self, system: &SystemId) -> bool {
            system.as_str() == CONTROLLER
        }

        async fn current(
            &self,
            system: &SystemId,
            _a: &Artifact,
        ) -> Result<Option<String>, String> {
            Ok(self.versions.lock().unwrap().get(system.as_str()).cloned())
        }

        async fn roll(
            &self,
            system: &SystemId,
            _a: &Artifact,
            request: RollRequest<'_>,
        ) -> RollResult {
            let ops = FakeOps {
                fleet: self,
                system: system.to_string(),
            };
            system_lifecycle::target_roll::roll_one_target(&ops, request).await
        }

        async fn confirm(
            &self,
            system: &SystemId,
            _a: &Artifact,
            version: &str,
            timing: GateTiming,
        ) -> Result<(), String> {
            FakeOps {
                fleet: self,
                system: system.to_string(),
            }
            .confirm(version, timing)
            .await
        }

        async fn restore(
            &self,
            system: &SystemId,
            _a: &Artifact,
            from: Option<&str>,
            failure: String,
        ) -> RollResult {
            let ops = FakeOps {
                fleet: self,
                system: system.to_string(),
            };
            system_lifecycle::target_roll::restore(&ops, from, failure).await
        }
    }

    struct FakeGuard {
        now: i64,
        close_after_beats: Option<usize>,
        authority: Mutex<Result<(), String>>,
        modes: HashMap<String, UpdateMode>,
        beats: Mutex<usize>,
    }

    impl FakeGuard {
        fn at(now: i64) -> Self {
            Self {
                now,
                close_after_beats: None,
                authority: Mutex::new(Ok(())),
                modes: HashMap::new(),
                beats: Mutex::new(0),
            }
        }
    }

    impl RollGuard for FakeGuard {
        fn now(&self) -> i64 {
            let beats = *self.beats.lock().unwrap();
            match self.close_after_beats {
                Some(n) if beats >= n => MONDAY_NOON,
                _ => self.now,
            }
        }

        fn authority(&self) -> Result<(), String> {
            self.authority.lock().unwrap().clone()
        }

        fn mode(&self, _a: &Artifact, system: &SystemId) -> UpdateMode {
            self.modes
                .get(system.as_str())
                .copied()
                .unwrap_or(UpdateMode::Auto)
        }

        fn heartbeat(&self) {
            *self.beats.lock().unwrap() += 1;
        }
    }

    const MONDAY_3AM: i64 = 4 * 86_400 + 3 * 3600;
    const MONDAY_NOON: i64 = 4 * 86_400 + 12 * 3600;
    const RC1: &str = "0.2.9-rc.1";
    const RC2: &str = "0.2.9-rc.2";

    fn fleet() -> FakeFleet {
        FakeFleet::on(&[(CONTROLLER, RC1), (NAS, RC1), (MEDIA, RC1)])
    }

    fn exec<'a>(book: &'a MemBook, fleet: &'a FakeFleet, guard: &'a dyn RollGuard) -> Executor<'a> {
        Executor {
            book,
            roller: fleet,
            guard,
            actor: "ann",
        }
    }

    fn apply(system: &str, v: &str) -> String {
        format!("apply {system} {v} pinned=1")
    }

    #[tokio::test]
    async fn nothing_rolls_outside_the_window_unless_forced() {
        let plan = orca_plan();
        let book = MemBook::with(&plan);
        let fleet = fleet();
        let guard = FakeGuard::at(MONDAY_NOON);
        let id = plan.id.as_str();
        assert_eq!(
            exec(&book, &fleet, &guard).advance(id).await.unwrap(),
            Advance::Idle
        );
        assert!(fleet.calls().is_empty());
        book.change(id, |p| apply_control(p, ControlAction::Force).is_ok());
        let out = exec(&book, &fleet, &guard).advance(id).await.unwrap();
        assert!(matches!(out, Advance::Settled(..)), "{out:?}");
        assert!(fleet.calls().contains(&apply(MEDIA, RC2)));
        assert!(
            !fleet.calls().contains(&apply(CONTROLLER, RC2)),
            "a force covers the current ring only"
        );
    }

    #[tokio::test]
    async fn rings_roll_in_order_and_soak_before_the_controller_rolls_alone() {
        let plan = orca_plan();
        let id = plan.id.as_str();
        let book = MemBook::with(&plan);
        let fleet = fleet();
        let guard = FakeGuard::at(MONDAY_3AM);
        let out = exec(&book, &fleet, &guard).advance(id).await.unwrap();
        assert!(
            matches!(out, Advance::Settled(_, RingOutcome::Advanced)),
            "{out:?}"
        );
        assert_eq!(
            fleet.calls(),
            vec![
                apply(MEDIA, RC2),
                format!("gate {MEDIA} {RC2}"),
                apply(NAS, RC2),
                format!("gate {NAS} {RC2}")
            ]
        );
        assert_eq!(
            *guard.beats.lock().unwrap(),
            2,
            "the fleet lock is renewed per system"
        );
        assert_eq!(
            exec(&book, &fleet, &guard).advance(id).await.unwrap(),
            Advance::Idle,
            "the ring soaks"
        );

        let later = FakeGuard::at(MONDAY_3AM + 31 * 60);
        assert_eq!(
            exec(&book, &fleet, &later).advance(id).await.unwrap(),
            Advance::Restarting
        );
        assert_eq!(fleet.calls().last(), Some(&apply(CONTROLLER, RC2)));
        assert_eq!(book.plan(id).state, PlanState::Rolling);

        let recovered = exec(&book, &fleet, &later).recover(id).await.unwrap();
        let Advance::Settled(done, RingOutcome::Advanced) = recovered else {
            panic!("expected completion, got {recovered:?}");
        };
        assert_eq!(done.state, PlanState::Completed);
        assert!(
            book.actions(id)
                .contains(&(AuditAction::Completed, AuditOutcome::Ok))
        );
    }

    #[tokio::test]
    async fn a_lenient_probe_fails_the_gate_and_the_system_is_rolled_back() {
        let plan = orca_plan();
        let id = plan.id.as_str();
        let book = MemBook::with(&plan);
        let fleet = fleet();
        fleet.script(MEDIA, &[Probe::Reports(RC1); 6]);
        let guard = FakeGuard::at(MONDAY_3AM);
        let out = exec(&book, &fleet, &guard).advance(id).await.unwrap();
        let Advance::Settled(halted, RingOutcome::Halted) = out else {
            panic!("expected a halt, got {out:?}");
        };
        assert_eq!(halted.state, PlanState::Halted);
        let media = halted.targets().find(|t| t.host == "media").unwrap();
        assert_eq!(media.status, RollTargetStatus::RolledBack);
        assert!(
            fleet
                .calls()
                .contains(&format!("apply {MEDIA} {RC1} pinned=0"))
        );
        assert!(
            !fleet.calls().iter().any(|c| c.contains(NAS)),
            "nothing after a failure is touched"
        );
        let actions = book.actions(id);
        assert!(
            actions.contains(&(AuditAction::Rollback, AuditOutcome::Ok)),
            "{actions:?}"
        );
        assert!(
            actions.contains(&(AuditAction::Halted, AuditOutcome::Failed)),
            "{actions:?}"
        );
        assert_eq!(
            exec(&book, &fleet, &guard).advance(id).await.unwrap(),
            Advance::Idle
        );
    }

    #[tokio::test]
    async fn a_slow_restart_with_probe_errors_is_not_a_failure() {
        let plan = orca_plan();
        let id = plan.id.as_str();
        let book = MemBook::with(&plan);
        let fleet = fleet();
        fleet.script(
            MEDIA,
            &[
                Probe::Error("refused"),
                Probe::Error("refused"),
                Probe::Reports(RC1),
            ],
        );
        let guard = FakeGuard::at(MONDAY_3AM);
        exec(&book, &fleet, &guard).advance(id).await.unwrap();
        let media = book
            .plan(id)
            .targets()
            .find(|t| t.host == "media")
            .cloned()
            .unwrap();
        assert_eq!(media.status, RollTargetStatus::Healthy);
    }

    #[tokio::test]
    async fn a_rollback_to_a_release_that_is_gone_fails_the_rollback() {
        let plan = orca_plan();
        let id = plan.id.as_str();
        let book = MemBook::with(&plan);
        let mut fleet = fleet();
        fleet.broken = vec![
            (MEDIA.to_owned(), RC2.to_owned()),
            (MEDIA.to_owned(), RC1.to_owned()),
        ];
        let guard = FakeGuard::at(MONDAY_3AM);
        exec(&book, &fleet, &guard).advance(id).await.unwrap();
        let after = book.plan(id);
        let media = after.targets().find(|t| t.host == "media").unwrap();
        assert_eq!(media.status, RollTargetStatus::RollbackFailed);
        assert!(
            media
                .reason
                .as_deref()
                .unwrap()
                .contains("release 0.2.9-rc.1 is gone")
        );
        assert_eq!(after.state, PlanState::Halted);
    }

    #[tokio::test]
    async fn a_system_already_on_the_release_or_newer_is_never_downgraded() {
        let plan = orca_plan();
        let id = plan.id.as_str();
        let book = MemBook::with(&plan);
        let fleet = FakeFleet::on(&[(CONTROLLER, RC1), (NAS, RC1), (MEDIA, "0.2.9-rc.3")]);
        let guard = FakeGuard::at(MONDAY_3AM);
        exec(&book, &fleet, &guard).advance(id).await.unwrap();
        let media = book
            .plan(id)
            .targets()
            .find(|t| t.host == "media")
            .cloned()
            .unwrap();
        assert_eq!(media.status, RollTargetStatus::Withdrawn);
        assert!(
            !fleet
                .calls()
                .iter()
                .any(|c| c.starts_with(&format!("apply {MEDIA}")))
        );
        assert!(
            fleet.calls().contains(&apply(NAS, RC2)),
            "the ring carries on"
        );
    }

    #[tokio::test]
    async fn a_policy_switched_to_manual_after_planning_stops_the_apply() {
        let plan = orca_plan();
        let id = plan.id.as_str();
        let book = MemBook::with(&plan);
        let fleet = fleet();
        let mut guard = FakeGuard::at(MONDAY_3AM);
        guard.modes.insert(MEDIA.to_owned(), UpdateMode::Manual);
        guard.modes.insert(NAS.to_owned(), UpdateMode::Protected);
        exec(&book, &fleet, &guard).advance(id).await.unwrap();
        assert!(fleet.calls().is_empty(), "{:?}", fleet.calls());
        let after = book.plan(id);
        assert!(
            after.rings[0]
                .targets
                .iter()
                .all(|t| t.status == RollTargetStatus::Withdrawn)
        );
    }

    #[tokio::test]
    async fn the_window_is_checked_before_every_system() {
        let plan = orca_plan();
        let id = plan.id.as_str();
        let book = MemBook::with(&plan);
        let fleet = fleet();
        let mut guard = FakeGuard::at(MONDAY_3AM);
        guard.close_after_beats = Some(1);
        exec(&book, &fleet, &guard).advance(id).await.unwrap();
        assert!(fleet.calls().contains(&apply(MEDIA, RC2)));
        assert!(
            !fleet.calls().contains(&apply(NAS, RC2)),
            "the window closed mid-ring"
        );
        let nas = book
            .plan(id)
            .targets()
            .find(|t| t.host == "nas")
            .cloned()
            .unwrap();
        assert_eq!(nas.status, RollTargetStatus::Pending);
        assert_eq!(book.plan(id).state, PlanState::Scheduled);
    }

    #[tokio::test]
    async fn revoked_authority_stops_mid_roll_and_a_reapply_resumes() {
        let plan = orca_plan();
        let id = plan.id.as_str();
        let book = MemBook::with(&plan);
        let fleet = fleet();
        let guard = FakeGuard::at(MONDAY_3AM);
        assert!(exec(&book, &fleet, &guard).recover(id).await.unwrap() == Advance::Idle);
        let revoking = RevokingGuard {
            inner: &guard,
            allowed: Mutex::new(2),
        };
        let out = exec(&book, &fleet, &revoking).advance(id).await.unwrap();
        assert!(matches!(out, Advance::AuthorityLost(_)), "{out:?}");
        assert_eq!(
            fleet.calls(),
            vec![apply(MEDIA, RC2), format!("gate {MEDIA} {RC2}")]
        );
        assert_eq!(book.plan(id).state, PlanState::Scheduled);
        let out = exec(&book, &fleet, &guard).advance(id).await.unwrap();
        assert!(matches!(out, Advance::Settled(..)), "{out:?}");
        assert!(
            fleet.calls().contains(&apply(NAS, RC2)),
            "re-applied authority carries on"
        );
    }

    struct RevokingGuard<'a> {
        inner: &'a FakeGuard,
        allowed: Mutex<u32>,
    }

    impl RollGuard for RevokingGuard<'_> {
        fn now(&self) -> i64 {
            self.inner.now()
        }

        fn authority(&self) -> Result<(), String> {
            let granted = {
                let mut left = self.allowed.lock().unwrap();
                let granted = *left > 0;
                if granted {
                    *left -= 1;
                }
                granted
            };
            if granted {
                Ok(())
            } else {
                Err("`ann` is no longer an admin".to_owned())
            }
        }

        fn mode(&self, a: &Artifact, s: &SystemId) -> UpdateMode {
            self.inner.mode(a, s)
        }

        fn heartbeat(&self) {
            self.inner.heartbeat();
        }
    }

    #[tokio::test]
    async fn a_pause_stops_the_roll_before_the_next_system() {
        let plan = orca_plan();
        let id = plan.id.as_str();
        let book = MemBook::with(&plan);
        book.change(id, |p| apply_control(p, ControlAction::Pause).is_ok());
        let fleet = fleet();
        let guard = FakeGuard::at(MONDAY_3AM);
        assert_eq!(
            exec(&book, &fleet, &guard).advance(id).await.unwrap(),
            Advance::Idle
        );
        assert!(fleet.calls().is_empty());
    }

    #[tokio::test]
    async fn an_applying_system_in_a_paused_plan_is_recovered_and_the_pause_kept() {
        let mut plan = orca_plan();
        plan.state = PlanState::Paused;
        plan.rings[0].targets[0].status = RollTargetStatus::Applying;
        let id = plan.id.as_str();
        let book = MemBook::with(&plan);
        let fleet = FakeFleet::on(&[(MEDIA, RC2)]);
        let guard = FakeGuard::at(MONDAY_3AM);
        exec(&book, &fleet, &guard).recover(id).await.unwrap();
        let after = book.plan(id);
        assert_eq!(after.rings[0].targets[0].status, RollTargetStatus::Healthy);
        assert_eq!(after.state, PlanState::Paused);
    }

    #[tokio::test]
    async fn a_failed_controller_restart_is_not_reapplied() {
        let mut plan = orca_plan();
        plan.state = PlanState::Rolling;
        for t in &mut plan.rings[0].targets {
            t.status = RollTargetStatus::Healthy;
        }
        plan.rings[1].targets[0].status = RollTargetStatus::Applying;
        let id = plan.id.as_str();
        let book = MemBook::with(&plan);
        let fleet = fleet();
        let guard = FakeGuard::at(MONDAY_3AM);
        let out = exec(&book, &fleet, &guard).recover(id).await.unwrap();
        let Advance::Settled(halted, RingOutcome::Halted) = out else {
            panic!("expected a halt, got {out:?}");
        };
        assert_eq!(halted.rings[1].targets[0].status, RollTargetStatus::Failed);
        assert!(fleet.calls().is_empty(), "{:?}", fleet.calls());
    }

    #[test]
    fn daemons_roll_before_plugins_but_never_block_them_forever() {
        let orca = orca_plan();
        let mut plugin = orca_plan();
        plugin.id = utils::id::Id::mint();
        plugin.artifact = Artifact::Plugin {
            name: "caddy".to_owned(),
        };
        let stored = |p: &RolloutPlan| StoredPlan {
            plan: p.clone(),
            seq: 0,
        };
        let plans = [stored(&plugin), stored(&orca)];
        assert_eq!(next_plans(&plans, |_| true), vec![orca.id.to_string()]);
        let only_plugin_ready = |p: &RolloutPlan| p.artifact != Artifact::Orca;
        assert_eq!(
            next_plans(&plans, only_plugin_ready),
            vec![plugin.id.to_string()],
            "a daemon plan waiting for its window does not hold plugins back"
        );
    }
}
