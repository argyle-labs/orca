use containers::breaker::BreakerStore;
use containers::reconciler::{
    self, RealMountProbe, ReconcileAction, ReconcileInput, ReconcileOutput,
};
use notifications::dismissable::{RaiseInput, Severity};
use std::sync::Arc;
use std::time::Duration;
use system::periodic;
use system::remediation::{self, RemediationPolicy};
use tokio::task::JoinHandle;
use tracing::{debug, info, warn};

/// `source` the driver's dismissable notifications carry, for scoping.
const NOTIFY_SOURCE: &str = "remediation:containers.reconcile";
/// Stable key for the reconcile-proposal notification (idempotent upsert — a
/// still-actionable condition surfaces as one row, not a per-tick spam).
const NOTIFY_KEY: &str = "remediation:containers:reconcile";

/// Seconds between reconcile ticks. Matches the storage converge cadence.
pub const INTERVAL_SECS: u64 = 30;

/// How a tick should run the reconciler, derived purely from the host policy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReconcilePlan {
    /// True ⇒ read-only pass: the reconciler classifies + probes but takes NO
    /// state-changing action (no start, no wedge recovery, no breaker mutation).
    pub dry_run: bool,
    /// True ⇒ raise a dismissable notification summarizing the actionable rows.
    pub notify: bool,
}

#[must_use]
pub const fn plan_from_policy(policy: RemediationPolicy) -> ReconcilePlan {
    ReconcilePlan {
        dry_run: !policy.acts(),
        notify: policy.notifies(),
    }
}

#[must_use]
pub fn actionable_summary(out: &ReconcileOutput) -> Vec<String> {
    out.rows
        .iter()
        .filter(|r| {
            matches!(
                r.action,
                ReconcileAction::Started
                    | ReconcileAction::HeldPendingBreaker
                    | ReconcileAction::BlockedStaleMount
            )
        })
        .map(|r| {
            format!(
                "{} ({}:{}) on {} — {}",
                r.name,
                r.runtime.as_str(),
                r.id,
                r.host,
                action_word(r.action)
            )
        })
        .collect()
}

const fn action_word(a: ReconcileAction) -> &'static str {
    match a {
        ReconcileAction::Started => "start",
        ReconcileAction::HeldPendingBreaker => "held (circuit breaker open)",
        ReconcileAction::BlockedStaleMount => "blocked (stale mount)",
        // Non-actionable rows never reach here (filtered out above).
        ReconcileAction::SkippedPolicy | ReconcileAction::SkippedLabel | ReconcileAction::NoOp => {
            ""
        }
    }
}

/// Outcome of one reconcile pass — the raw reconcile result plus whether a
/// notification was raised. Returned so the tick can log it and tests can assert
/// on the policy gate + notification seam.
#[derive(Debug)]
pub struct PassOutcome {
    pub reconcile: ReconcileOutput,
    pub notified: bool,
}

pub async fn reconcile_pass(
    policy: RemediationPolicy,
    adapters: Vec<Arc<dyn container_runtime::RuntimeAdapter>>,
    breaker_store: &dyn BreakerStore,
) -> ReconcileOutput {
    let plan = plan_from_policy(policy);
    let probe = RealMountProbe;
    reconciler::reconcile(ReconcileInput {
        adapters,
        probe: &probe,
        dispatcher: None,
        breaker_store,
        dry_run: plan.dry_run,
    })
    .await
}

#[must_use]
pub fn notify_pass(policy: RemediationPolicy, out: &ReconcileOutput) -> bool {
    let plan = plan_from_policy(policy);
    if !plan.notify {
        return false;
    }
    let summary = actionable_summary(out);
    if summary.is_empty() {
        return false;
    }
    raise_notification(plan.dry_run, &summary);
    true
}

pub async fn run_pass(
    policy: RemediationPolicy,
    adapters: Vec<Arc<dyn container_runtime::RuntimeAdapter>>,
    breaker_store: &dyn BreakerStore,
) -> anyhow::Result<PassOutcome> {
    let reconcile = reconcile_pass(policy, adapters, breaker_store).await;
    let notified = notify_pass(policy, &reconcile);
    Ok(PassOutcome {
        reconcile,
        notified,
    })
}

/// Raise the dismissable proposal/record notification. Under a read-only pass
/// the summary is the PROPOSED action set (operator approves by opting the host
/// into an acting policy); under an acting pass it records what was applied.
/// Best-effort: a DB/notify error must never fail the tick.
fn raise_notification(dry_run: bool, summary: &[String]) {
    let verb = if dry_run { "proposed" } else { "applied" };
    let title = format!("Container reconcile: {} action(s) {verb}", summary.len());
    let input = RaiseInput {
        key: NOTIFY_KEY.to_owned(),
        source: NOTIFY_SOURCE.to_owned(),
        source_ref: None,
        severity: Severity::Warn,
        actionable: dry_run,
        fix: None,
        title,
        body: Some(summary.join("\n")),
        user_id: None,
    };
    if let Err(e) = notifications::dismissable::raise(&input) {
        warn!("[containers.reconcile] notify raise failed: {e}");
    }
}

/// One reconcile pass for this host: resolve the registered adapters, read the
/// remediation policy, run the reconciler under the policy gate, and raise a
/// notification when the policy notifies. Best-effort — a db/policy error logs
/// and the loop keeps ticking (defaulting to the conservative `notify`).
async fn tick() -> anyhow::Result<()> {
    let adapters = containers::registered_adapters();
    if adapters.is_empty() {
        debug!("[containers.reconcile] no runtime adapters registered; skipping tick");
        return Ok(());
    }
    // Read the policy synchronously (conn is `!Send`), then drop the conn
    // before the reconcile await; a fresh conn is opened after for the notify.
    let policy = db::pool::with_pooled_or_open(|conn| {
        Ok(remediation::policy(conn).unwrap_or_else(|e| {
            warn!("[containers.reconcile] could not read remediation policy ({e}); defaulting to notify");
            RemediationPolicy::default()
        }))
    })?;
    let breaker_store = reconciler::default_breaker_store();
    let out = reconcile_pass(policy, adapters, breaker_store.as_ref()).await;

    // Only notify when the policy notifies AND the pass produced actionable
    // rows. In steady state (nothing actionable) this is a no-op, the common
    // case since the gate defaults to dry-run notify.
    let plan = plan_from_policy(policy);
    let n = actionable_summary(&out).len();
    let notified = if plan.notify && n > 0 {
        notify_pass(policy, &out)
    } else {
        false
    };

    if n > 0 {
        info!(
            "[containers.reconcile] policy={} dry_run={} actionable={} notified={}",
            policy.as_str(),
            plan.dry_run,
            n,
            notified
        );
    }
    for e in &out.adapter_errors {
        // On a host without this runtime the adapter fails to list every ~2s
        // (e.g. "Socket not found: /var/run/docker.sock"). Throttle the log per
        // (runtime, error) so it surfaces once, then at most once per 5 min —
        // control flow is unchanged, only the emission.
        // Key by runtime ONLY — never embed `e.message`. The message carries
        // variable content (os-error codes, paths, timings), so keying by it
        // minted a fresh permanent throttle entry every tick (the fleet leak).
        // One warn per runtime per interval is the intent; the body still logs
        // the current message.
        let key = format!("reconcile:list:{}", e.runtime.as_str());
        if plugin_toolkit::logging::should_warn_throttled(&key, Duration::from_mins(5)) {
            warn!(
                "[containers.reconcile] adapter {} list error: {}",
                e.runtime.as_str(),
                e.message
            );
        }
    }
    for e in &out.start_errors {
        warn!(
            "[containers.reconcile] start error for {} on {}: {}",
            e.name, e.host, e.message
        );
    }
    Ok(())
}

/// Spawn the per-host container-reconcile loop. Returns the periodic handle the
/// daemon leaks for the process lifetime (scheduler convention).
#[must_use]
pub fn spawn() -> JoinHandle<()> {
    periodic::spawn(
        periodic::PeriodicSpec {
            name: "containers.reconcile.run",
            initial_delay: Duration::from_secs(15),
            interval: Duration::from_secs(INTERVAL_SECS),
        },
        periodic::boxed(|| async { tick().await }),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use container_runtime::{
        AdapterError, Container, ContainerState, ListFilter, LogTail, RestartPolicy,
        RuntimeAdapter, RuntimeKind,
    };
    use derive::orca_async;
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// Adapter over one down (`Created`, `unless-stopped`) container that counts
    /// `start()` calls so the policy gate is observable without a live runtime.
    struct MockAdapter {
        starts: Arc<AtomicUsize>,
    }

    #[orca_async]
    impl RuntimeAdapter for MockAdapter {
        fn kind(&self) -> RuntimeKind {
            RuntimeKind::Docker
        }
        async fn list(&self, _filter: &ListFilter) -> Result<Vec<Container>, AdapterError> {
            Ok(vec![down_container()])
        }
        async fn inspect(&self, id: &str) -> Result<Container, AdapterError> {
            Err(AdapterError::NotFound(id.into()))
        }
        async fn start(&self, _id: &str) -> Result<(), AdapterError> {
            self.starts.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }
        async fn stop(&self, _id: &str) -> Result<(), AdapterError> {
            Ok(())
        }
        async fn restart(&self, _id: &str) -> Result<(), AdapterError> {
            Ok(())
        }
        async fn logs(&self, _id: &str, _tail: LogTail) -> Result<String, AdapterError> {
            Ok(String::new())
        }
    }

    fn down_container() -> Container {
        Container {
            id: "abc123".into(),
            name: "sonarr".into(),
            runtime: RuntimeKind::Docker,
            host: "charlie".into(),
            state: ContainerState::Created,
            health: contract::health::Health::Unknown,
            restart_policy: RestartPolicy::UnlessStopped,
            image: None,
            labels: Vec::new(),
            mounts: Vec::new(),
            ports: Vec::new(),
            started_at: None,
            finished_at: None,
            restart_count: 0,
            exit_code: None,
            startup: None,
        }
    }

    fn adapters(starts: &Arc<AtomicUsize>) -> Vec<Arc<dyn RuntimeAdapter>> {
        vec![Arc::new(MockAdapter {
            starts: Arc::clone(starts),
        })]
    }

    // (d) The default policy resolves to Notify and gates OUT the restart action.
    #[test]
    fn default_policy_gates_out_restart() {
        assert_eq!(RemediationPolicy::default(), RemediationPolicy::Notify);
        let plan = plan_from_policy(RemediationPolicy::default());
        assert!(
            plan.dry_run,
            "default policy must run read-only (no restart)"
        );
        assert!(plan.notify, "default policy still notifies the proposal");
    }

    // (a) A tick invokes reconcile; under an acting policy the down container is
    // restarted (start() called exactly once).
    #[tokio::test]
    async fn auto_fix_invokes_reconcile_and_restarts() {
        let starts = Arc::new(AtomicUsize::new(0));
        let store = containers::breaker::MemoryStore::new();
        let out = run_pass(RemediationPolicy::AutoFix, adapters(&starts), &store)
            .await
            .unwrap();
        assert_eq!(
            starts.load(Ordering::SeqCst),
            1,
            "auto_fix must restart the down container"
        );
        assert!(!out.notified, "auto_fix acts silently");
        assert_eq!(actionable_summary(&out.reconcile).len(), 1);
    }

    // (b) policy=Notify → NO restart action taken, notification emitted.
    #[tokio::test]
    async fn notify_does_not_restart_but_notifies() {
        let starts = Arc::new(AtomicUsize::new(0));
        let store = containers::breaker::MemoryStore::new();
        let out = run_pass(RemediationPolicy::Notify, adapters(&starts), &store)
            .await
            .unwrap();
        assert_eq!(
            starts.load(Ordering::SeqCst),
            0,
            "notify must NEVER restart a container"
        );
        assert!(out.notified, "notify must raise the proposal notification");
        assert_eq!(actionable_summary(&out.reconcile).len(), 1);
    }

    // (c) policy=AutoFixNotify → restart action taken AND notification emitted.
    #[tokio::test]
    async fn auto_fix_notify_restarts_and_notifies() {
        let starts = Arc::new(AtomicUsize::new(0));
        let store = containers::breaker::MemoryStore::new();
        let out = run_pass(RemediationPolicy::AutoFixNotify, adapters(&starts), &store)
            .await
            .unwrap();
        assert_eq!(starts.load(Ordering::SeqCst), 1);
        assert!(out.notified);
    }

    // Disabled: read-only AND silent (no restart, no notification).
    #[tokio::test]
    async fn disabled_is_silent_and_does_not_restart() {
        let starts = Arc::new(AtomicUsize::new(0));
        let store = containers::breaker::MemoryStore::new();
        let out = run_pass(RemediationPolicy::Disabled, adapters(&starts), &store)
            .await
            .unwrap();
        assert_eq!(starts.load(Ordering::SeqCst), 0);
        assert!(!out.notified);
    }

    // #583: the tests above raise a REAL notification — `notify_pass` writes to
    // whatever store the process resolves. One of them put fixture data
    // actionable for two weeks as the only notification on the fleet.
    //
    // The fix is that a test binary cannot resolve live state at all, so assert
    // the property here, at the site that leaked, rather than trusting the
    // harness: whatever these tests write, it is not the operator's store.
    #[test]
    fn a_raise_from_these_tests_cannot_land_in_the_live_store() {
        let db = contract::config::db_path().expect("db path resolves under test");
        assert!(
            db.starts_with(std::env::temp_dir()),
            "reconcile tests must write to the sandbox, got {db:?}"
        );
        if let Some(home) = utils::env::var_os("HOME") {
            assert!(
                !db.starts_with(std::path::PathBuf::from(home).join(".orca")),
                "never the live state dir: {db:?}"
            );
        }
    }
}
