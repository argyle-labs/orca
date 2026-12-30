use std::sync::Arc;
use std::time::Duration;

use anyhow::Result;
use rusqlite::Connection;
use system::system_id::SystemId;
use system::update_state::Channel;

use crate::fleet::{FleetDriver, MeshFleet};
use crate::plan::{PlanState, PlannedRelease, RolloutPlan, build_plan, retry_unreachable};
use crate::policy::RolloutPolicy;
use crate::release::{Artifact, RegistrySource, ReleaseFeed, VerifyError};
use crate::store::{self, PlanPage, ReleaseWatchRow, StoredPlan};

const WATCH_INTERVAL: Duration = Duration::from_mins(10);
const WATCH_DELAY: Duration = Duration::from_mins(3);
const ADMIN: contract::roles::RoleName = contract::roles::RoleName::Admin;
const KEEP_FINISHED_PLANS: usize = 200;
const AUTHORITY_NOTICE: &str = "authority";

#[must_use]
pub fn watched(policy: &RolloutPolicy, roster: &[SystemId]) -> Vec<(Artifact, Channel)> {
    let mut out: Vec<(Artifact, Channel)> = Vec::new();
    let mut push = |artifact: Artifact, channel: Channel| {
        if !out.iter().any(|(a, c)| *a == artifact && *c == channel) {
            out.push((artifact, channel));
        }
    };
    for id in roster.iter().chain(policy.named_systems()) {
        push(Artifact::Orca, policy.effective(id).channel);
    }
    for plugin in &policy.document().plugins {
        for id in &plugin.systems {
            push(
                Artifact::Plugin {
                    name: plugin.name.clone(),
                },
                policy.plugin_effective(plugin, id).channel,
            );
        }
    }
    out
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckFailure {
    pub artifact: Artifact,
    pub version: String,
    pub error: VerifyError,
}

#[derive(Debug, Default)]
pub struct WatchOutcome {
    pub releases: Vec<ReleaseWatchRow>,
    pub plans: Vec<RolloutPlan>,
    pub checks: Vec<CheckFailure>,
    pub revised: Vec<StoredPlan>,
}

pub trait WatchBook: Send + Sync {
    fn already_planned(
        &self,
        artifact: &Artifact,
        channel: Channel,
        version: &str,
        revision: &str,
    ) -> bool;
    fn blocked(&self, artifact: &Artifact, version: &str) -> Option<String>;
}

pub(crate) struct WatchInputs<'a> {
    pub policy: &'a RolloutPolicy,
    pub roster: &'a [SystemId],
    pub source: &'a dyn ReleaseFeed,
    pub fleet: &'a dyn FleetDriver,
    pub book: &'a dyn WatchBook,
    pub active: &'a [StoredPlan],
}

async fn check_release(
    inputs: &WatchInputs<'_>,
    artifact: &Artifact,
    channel: Channel,
    row: &mut ReleaseWatchRow,
    outcome: &mut WatchOutcome,
) {
    let Some(version) = row.latest.clone() else {
        return;
    };
    if inputs
        .book
        .already_planned(artifact, channel, &version, inputs.policy.revision())
    {
        return;
    }
    if let Some(reason) = inputs.book.blocked(artifact, &version) {
        row.error = Some(format!("{version} is not planned: {reason}"));
        return;
    }
    match inputs.source.verify(artifact, &version).await {
        Err(error) => {
            row.error = Some(format!("verification of {version} {error}"));
            outcome.checks.push(CheckFailure {
                artifact: artifact.clone(),
                version,
                error,
            });
        }
        Ok(verification) => {
            let observed = inputs.fleet.observe(artifact).await;
            let release = PlannedRelease {
                artifact,
                channel,
                version: &version,
                verification: &verification,
            };
            outcome
                .plans
                .extend(build_plan(inputs.policy, &release, &observed));
        }
    }
}

pub(crate) async fn gather(inputs: WatchInputs<'_>) -> WatchOutcome {
    let mut outcome = WatchOutcome::default();
    for (artifact, channel) in watched(inputs.policy, inputs.roster) {
        let mut row = ReleaseWatchRow {
            artifact: artifact.clone(),
            channel,
            latest: None,
            error: None,
            checked_at: utils::time::now_rfc3339(),
        };
        match inputs.source.latest(&artifact, channel).await {
            Err(e) => row.error = Some(format!("{e:#}")),
            Ok(latest) => row.latest = latest,
        }
        check_release(&inputs, &artifact, channel, &mut row, &mut outcome).await;
        outcome.releases.push(row);
    }
    for stored in inputs.active {
        let unreachable = stored
            .plan
            .held
            .iter()
            .any(|h| h.reason == crate::plan::PlanHold::Unreachable);
        if !unreachable || stored.plan.state.is_terminal() {
            continue;
        }
        let observed = inputs.fleet.observe(&stored.plan.artifact).await;
        let mut revised = stored.clone();
        if retry_unreachable(&mut revised.plan, inputs.policy, &observed) > 0 {
            revised.plan.updated_at = utils::time::now();
            outcome.revised.push(revised);
        }
    }
    outcome
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct WatchRecorded {
    pub inserted: Vec<String>,
    pub superseded: Vec<String>,
    pub notices: Vec<(String, String)>,
}

pub fn record(conn: &Connection, outcome: &WatchOutcome, now: i64) -> Result<WatchRecorded> {
    let mut recorded = WatchRecorded::default();
    for row in &outcome.releases {
        if let Some(err) = &row.error {
            let key = format!("feed:{}:{}", row.artifact.key(), row.channel.as_marker());
            if store::should_notify(conn, &key, err, now)? {
                recorded.notices.push((
                    format!("{} ({})", row.artifact.label(), row.channel.as_marker()),
                    err.clone(),
                ));
            }
        }
        store::record_release(conn, row)?;
    }
    for check in &outcome.checks {
        store::record_check_failure(conn, &check.artifact, &check.version, &check.error, now)?;
    }
    for revised in &outcome.revised {
        store::save_plan(conn, revised)?;
    }
    for plan in &outcome.plans {
        if !store::insert_plan(conn, plan)? {
            continue;
        }
        recorded.inserted.push(plan.id.to_string());
        let open = store::list_plans(
            conn,
            PlanPage::every(&[PlanState::Scheduled, PlanState::Paused]),
        )?;
        for mut older in open {
            if older.plan.id == plan.id
                || older.plan.artifact != plan.artifact
                || older.plan.channel != plan.channel
                || older.plan.has_started()
            {
                continue;
            }
            older.plan.state = PlanState::Superseded;
            older.plan.updated_at = utils::time::now();
            if store::save_plan(conn, &older)? {
                recorded.superseded.push(older.plan.id.to_string());
            }
        }
    }
    store::prune(conn, KEEP_FINISHED_PLANS)?;
    Ok(recorded)
}

#[must_use]
pub fn plan_summary(plan: &RolloutPlan) -> String {
    let held: Vec<String> = plan
        .held
        .iter()
        .map(|h| {
            format!(
                "{} ({:?})",
                h.host.as_deref().unwrap_or(h.system_id.as_str()),
                h.reason
            )
            .to_lowercase()
        })
        .collect();
    format!(
        "{} systems in {} rings roll automatically; held: {}",
        plan.target_count(),
        plan.rings.len(),
        if held.is_empty() {
            "none".to_owned()
        } else {
            held.join(", ")
        }
    )
}

pub(crate) async fn notify(severity: notifications::Severity, title: String, body: String) {
    let event = notifications::Event::new(
        notifications::EventClass::Lifecycle,
        severity,
        title,
        "rollout",
    )
    .with_body(body);
    for outcome in notifications::emit(&event).await {
        tracing::debug!(?outcome, "rollout notification");
    }
}

pub(crate) async fn notify_once(
    key: &str,
    severity: notifications::Severity,
    title: String,
    body: String,
) {
    let now = utils::time::now().unix_seconds();
    let due = db::pool::Db::process()
        .write(|conn| store::should_notify(conn, key, &body, now))
        .unwrap_or(true);
    if due {
        notify(severity, title, body).await;
    }
}

pub(crate) struct ControllerSession {
    pub policy: RolloutPolicy,
    pub ctx: contract::ToolCtx,
    pub actor: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Authority {
    pub controller: SystemId,
    pub local: Option<String>,
    pub user: Option<(String, String)>,
}

pub fn authorize(authority: &Authority) -> Result<(), String> {
    let local = authority.local.as_deref().unwrap_or_default();
    if authority.controller.as_str() != local {
        return Err(format!(
            "this system ({local}) is not the controller the policy names ({})",
            authority.controller
        ));
    }
    match &authority.user {
        None => Err(
            "the operator who applied the rollout policy no longer exists; re-apply it".to_owned(),
        ),
        Some((name, role)) if !contract::roles::satisfies(role, ADMIN.as_str()) => Err(format!(
            "`{name}`, who applied the rollout policy, is no longer an admin; re-apply it"
        )),
        Some(_) => Ok(()),
    }
}

pub(crate) fn current_authority()
-> Result<Option<(RolloutPolicy, contract::CallerIdentity)>, String> {
    let Some(applied) = db::pool::Db::process()
        .read(store::load_policy)
        .map_err(|e| format!("{e:#}"))?
    else {
        return Ok(None);
    };
    let user = db::pool::Db::process()
        .read(|conn| identities::users::find_by_id(conn, &applied.actor.user_id))
        .map_err(|e| format!("{e:#}"))?;
    authorize(&Authority {
        controller: applied.policy.document().controller.clone(),
        local: system::host_identity::try_machine_id().map(str::to_owned),
        user: user.as_ref().map(|u| (u.username.clone(), u.role.clone())),
    })?;
    let Some(user) = user else {
        return Ok(None);
    };
    Ok(Some((
        applied.policy,
        contract::CallerIdentity {
            user_id: user.id,
            username: user.username,
            role: user.role,
            can_mutate: true,
        },
    )))
}

pub(crate) async fn controller(base: &contract::ToolCtx) -> Option<ControllerSession> {
    let held = db::pool::Db::process()
        .read(store::load_policy)
        .ok()
        .flatten()
        .is_some_and(|p| {
            Some(p.policy.document().controller.as_str()) == system::host_identity::try_machine_id()
        });
    match current_authority() {
        Ok(Some((policy, caller))) => {
            if let Err(e) =
                db::pool::Db::process().write(|conn| store::clear_notice(conn, AUTHORITY_NOTICE))
            {
                tracing::debug!(error = %format!("{e:#}"), "rollout notice not cleared");
            }
            Some(ControllerSession {
                actor: caller.username.clone(),
                ctx: base.clone().with_auth(caller),
                policy,
            })
        }
        Err(e) if held => {
            notify_once(
                AUTHORITY_NOTICE,
                notifications::Severity::Error,
                "rollout stopped: no authority".to_owned(),
                e,
            )
            .await;
            None
        }
        Ok(None) | Err(_) => None,
    }
}

#[derive(Debug, Clone, Copy)]
struct DbWatchBook;

impl WatchBook for DbWatchBook {
    fn already_planned(
        &self,
        artifact: &Artifact,
        channel: Channel,
        version: &str,
        revision: &str,
    ) -> bool {
        db::pool::Db::process()
            .read(|conn| store::plan_exists(conn, artifact, channel, version, revision))
            .unwrap_or(true)
    }

    fn blocked(&self, artifact: &Artifact, version: &str) -> Option<String> {
        let now = utils::time::now().unix_seconds();
        db::pool::Db::process()
            .read(|conn| store::check_blocked(conn, artifact, version, now))
            .unwrap_or_else(|e| Some(format!("{e:#}")))
    }
}

async fn watch_tick(base: Arc<contract::ToolCtx>) -> Result<()> {
    let Some(session) = controller(&base).await else {
        return Ok(());
    };
    let source = RegistrySource::new(session.ctx.clone());
    let fleet = MeshFleet::new(session.ctx.clone());
    let roster: Vec<SystemId> = crate::roster::fleet_roster()
        .into_iter()
        .map(|r| r.id)
        .collect();
    let active = db::pool::Db::process().read(|conn| {
        store::list_plans(
            conn,
            PlanPage::every(&[
                PlanState::Scheduled,
                PlanState::Paused,
                PlanState::Halted,
                PlanState::Rolling,
                PlanState::Completed,
            ]),
        )
    })?;
    let outcome = gather(WatchInputs {
        policy: &session.policy,
        roster: &roster,
        source: &source,
        fleet: &fleet,
        book: &DbWatchBook,
        active: &active,
    })
    .await;
    let now = utils::time::now().unix_seconds();
    let recorded = db::pool::Db::process().write(|conn| record(conn, &outcome, now))?;
    for plan in outcome
        .plans
        .iter()
        .filter(|p| recorded.inserted.contains(&p.id.to_string()))
    {
        let entry = crate::roll::AuditEntry {
            detail: Some(plan_summary(plan)),
            ..crate::roll::AuditEntry::for_plan(
                plan,
                &session.actor,
                crate::machine::AuditAction::Planned,
                crate::roll::AuditOutcome::Ok,
            )
        };
        if let Err(e) = db::pool::Db::process().write(|conn| store::record_audit(conn, &entry)) {
            tracing::warn!(error = %format!("{e:#}"), "rollout audit not written");
        }
        notify(
            notifications::Severity::Info,
            format!(
                "{} {} planned ({})",
                plan.artifact.label(),
                plan.version,
                plan.channel.as_marker()
            ),
            plan_summary(plan),
        )
        .await;
    }
    for (what, err) in recorded.notices {
        notify(
            notifications::Severity::Warn,
            format!("rollout: release check failed for {what}"),
            err,
        )
        .await;
    }
    Ok(())
}

pub fn spawn(build_ctx: fn(Arc<contract::config::Config>) -> contract::ToolCtx) {
    static SPAWNED: std::sync::OnceLock<()> = std::sync::OnceLock::new();
    if SPAWNED.set(()).is_err() {
        return;
    }
    let base = match db::startup::shared_config() {
        Ok(cfg) => Arc::new(build_ctx(cfg)),
        Err(e) => {
            tracing::warn!("rollout watcher not started: {e:#}");
            return;
        }
    };
    drop(system::periodic::spawn(
        system::periodic::PeriodicSpec {
            name: "rollout.watch",
            initial_delay: WATCH_DELAY,
            interval: WATCH_INTERVAL,
            record: system::periodic::Record::Every,
        },
        system::periodic::boxed({
            let base = Arc::clone(&base);
            move || watch_tick(Arc::clone(&base))
        }),
    ));
    crate::roll::spawn(base);
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use super::*;
    use crate::plan::tests::{CONTROLLER, MEDIA, fleet, id, policy, policy_source, verification};
    use crate::plan::{Observed, ObservedSystem, PlanHold, RollTargetStatus};
    use crate::release::Verification;

    struct FakeSource {
        latest: Option<&'static str>,
        verify: Result<(), VerifyError>,
        verified: Mutex<Vec<String>>,
    }

    #[async_trait::async_trait]
    impl ReleaseFeed for FakeSource {
        async fn latest(&self, artifact: &Artifact, _channel: Channel) -> Result<Option<String>> {
            match artifact {
                Artifact::Orca => Ok(self.latest.map(str::to_owned)),
                Artifact::Plugin { .. } => anyhow::bail!("registry down"),
            }
        }

        async fn verify(
            &self,
            _artifact: &Artifact,
            version: &str,
        ) -> Result<Verification, VerifyError> {
            self.verified.lock().unwrap().push(version.to_owned());
            self.verify.clone().map(|()| verification(None))
        }
    }

    struct FakeFleet(Vec<ObservedSystem>);

    #[async_trait::async_trait]
    impl FleetDriver for FakeFleet {
        async fn observe(&self, _artifact: &Artifact) -> Vec<ObservedSystem> {
            self.0.clone()
        }
    }

    #[derive(Default)]
    struct FakeBook {
        planned: Vec<(String, String)>,
        blocked: Option<String>,
    }

    impl WatchBook for FakeBook {
        fn already_planned(
            &self,
            _a: &Artifact,
            _c: Channel,
            version: &str,
            revision: &str,
        ) -> bool {
            self.planned
                .iter()
                .any(|(v, r)| v == version && r == revision)
        }

        fn blocked(&self, _a: &Artifact, _v: &str) -> Option<String> {
            self.blocked.clone()
        }
    }

    fn source(latest: Option<&'static str>, verify: Result<(), VerifyError>) -> FakeSource {
        FakeSource {
            latest,
            verify,
            verified: Mutex::new(Vec::new()),
        }
    }

    async fn run_with(
        src: &FakeSource,
        policy: &RolloutPolicy,
        book: &FakeBook,
        active: &[StoredPlan],
        observed: Vec<ObservedSystem>,
    ) -> WatchOutcome {
        let roster: Vec<SystemId> = fleet().into_iter().map(|o| o.id).collect();
        gather(WatchInputs {
            policy,
            roster: &roster,
            source: src,
            fleet: &FakeFleet(observed),
            book,
            active,
        })
        .await
    }

    async fn run(src: &FakeSource, book: &FakeBook) -> WatchOutcome {
        run_with(src, &policy(), book, &[], fleet()).await
    }

    #[test]
    fn the_watch_list_covers_every_channel_in_use() {
        let watched = watched(&policy(), &[id(CONTROLLER)]);
        assert!(watched.contains(&(Artifact::Orca, Channel::Beta)));
        assert!(watched.contains(&(
            Artifact::Plugin {
                name: "caddy".to_owned()
            },
            Channel::Beta
        )));
    }

    #[tokio::test]
    async fn a_new_verified_release_is_planned_once_per_policy_revision() {
        let src = source(Some("0.2.9-rc.2"), Ok(()));
        let outcome = run(&src, &FakeBook::default()).await;
        assert_eq!(outcome.plans.len(), 1);
        let plugin_row = outcome
            .releases
            .iter()
            .find(|r| r.artifact != Artifact::Orca)
            .unwrap();
        assert!(
            plugin_row
                .error
                .as_deref()
                .unwrap()
                .contains("registry down")
        );

        let book = FakeBook {
            planned: vec![("0.2.9-rc.2".to_owned(), policy().revision().to_owned())],
            blocked: None,
        };
        assert!(
            run(&src, &book).await.plans.is_empty(),
            "the same release and revision is not re-planned"
        );
        assert_eq!(src.verified.lock().unwrap().len(), 1, "nor re-verified");

        let changed =
            RolloutPolicy::parse(&policy_source().replace("soakMinutes = 30", "soakMinutes = 45"))
                .unwrap();
        let replanned = run_with(&src, &changed, &book, &[], fleet()).await;
        assert_eq!(
            replanned.plans.len(),
            1,
            "a policy change re-plans the same release"
        );
        assert_eq!(replanned.plans[0].policy_revision, changed.revision());
    }

    #[tokio::test]
    async fn a_rejected_release_is_recorded_and_a_known_bad_one_is_not_downloaded_again() {
        let src = source(
            Some("0.2.9-rc.2"),
            Err(VerifyError::Rejected("checksum mismatch".into())),
        );
        let outcome = run(&src, &FakeBook::default()).await;
        assert!(outcome.plans.is_empty());
        assert_eq!(outcome.checks.len(), 1);
        let book = FakeBook {
            planned: Vec::new(),
            blocked: Some("checksum mismatch".to_owned()),
        };
        let again = run(&src, &book).await;
        assert!(again.checks.is_empty());
        assert_eq!(
            src.verified.lock().unwrap().len(),
            1,
            "a known-bad release is not re-downloaded"
        );
        let orca = again
            .releases
            .iter()
            .find(|r| r.artifact == Artifact::Orca)
            .unwrap();
        assert!(orca.error.as_deref().unwrap().contains("checksum mismatch"));
    }

    #[tokio::test]
    async fn newer_releases_supersede_scheduled_and_paused_plans_that_never_started() {
        let conn = store::test_conn();
        let first = run(&source(Some("0.2.9-rc.2"), Ok(())), &FakeBook::default()).await;
        let recorded = record(&conn, &first, 0).unwrap();
        assert_eq!(recorded.inserted.len(), 1);
        assert_eq!(recorded.notices.len(), 1, "the registry error is new");
        let mut paused = store::get_plan(&conn, &recorded.inserted[0])
            .unwrap()
            .unwrap();
        crate::machine::apply_control(&mut paused.plan, crate::machine::ControlAction::Pause)
            .unwrap();
        assert!(store::save_plan(&conn, &paused).unwrap());

        let second = run(&source(Some("0.2.9-rc.3"), Ok(())), &FakeBook::default()).await;
        let recorded2 = record(&conn, &second, 60).unwrap();
        assert_eq!(
            recorded2.superseded, recorded.inserted,
            "a paused, unstarted plan is superseded"
        );
        assert!(
            recorded2.notices.is_empty(),
            "an unchanged error is not repeated"
        );
    }

    #[test]
    fn a_started_plan_is_never_superseded() {
        let conn = store::test_conn();
        let mut started = crate::plan::tests::orca_plan();
        started.rings[0].targets[0].status = RollTargetStatus::Healthy;
        store::insert_plan(&conn, &started).unwrap();
        let mut newer = crate::plan::tests::orca_plan();
        newer.version = "0.2.9-rc.3".to_owned();
        let recorded = record(
            &conn,
            &WatchOutcome {
                plans: vec![newer],
                ..WatchOutcome::default()
            },
            0,
        )
        .unwrap();
        assert!(recorded.superseded.is_empty());
    }

    #[tokio::test]
    async fn a_system_that_comes_back_joins_its_plan() {
        let mut observed = fleet();
        observed[3].artifact = Observed::Unreachable("no route".to_owned());
        let v = verification(None);
        let plan = build_plan(
            &policy(),
            &crate::plan::tests::release("0.2.9-rc.2", &v),
            &observed,
        )
        .unwrap();
        assert!(plan.held.iter().any(|h| h.reason == PlanHold::Unreachable));
        let active = vec![StoredPlan { plan, seq: 0 }];
        let book = FakeBook {
            planned: vec![("0.2.9-rc.2".to_owned(), policy().revision().to_owned())],
            blocked: None,
        };
        let outcome = run_with(
            &source(Some("0.2.9-rc.2"), Ok(())),
            &policy(),
            &book,
            &active,
            fleet(),
        )
        .await;
        assert_eq!(outcome.revised.len(), 1);
        assert!(
            outcome.revised[0]
                .plan
                .targets()
                .any(|t| t.system_id == id(MEDIA))
        );
    }

    #[test]
    fn only_the_named_controller_with_an_admin_actor_may_roll() {
        let ok = Authority {
            controller: id(CONTROLLER),
            local: Some(CONTROLLER.to_owned()),
            user: Some(("ann".to_owned(), "admin".to_owned())),
        };
        assert!(authorize(&ok).is_ok());
        let elsewhere = Authority {
            local: Some(MEDIA.to_owned()),
            ..ok.clone()
        };
        assert!(
            authorize(&elsewhere)
                .unwrap_err()
                .contains("not the controller")
        );
        let demoted = Authority {
            user: Some(("ann".to_owned(), "read".to_owned())),
            ..ok.clone()
        };
        assert!(
            authorize(&demoted)
                .unwrap_err()
                .contains("no longer an admin")
        );
        let gone = Authority { user: None, ..ok };
        assert!(authorize(&gone).unwrap_err().contains("no longer exists"));
    }

    #[test]
    fn the_summary_names_every_hold() {
        let s = plan_summary(&crate::plan::tests::orca_plan());
        assert!(s.starts_with("3 systems in 2 rings"), "{s}");
        assert!(s.contains("gateway (protected)"), "{s}");
    }
}
