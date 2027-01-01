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

const NOTIFY_SOURCE: &str = "remediation:containers.reconcile";
const NOTIFY_KEY: &str = "remediation:containers:reconcile";

pub const INTERVAL_SECS: u64 = 30;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReconcilePlan {
    pub dry_run: bool,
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
        ReconcileAction::SkippedPolicy | ReconcileAction::SkippedLabel | ReconcileAction::NoOp => {
            ""
        }
    }
}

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

fn raise_notification(dry_run: bool, summary: &[String]) {
    let verb = if dry_run { "proposed" } else { "applied" };
    let title = format!("Container reconcile: {} action(s) {verb}", summary.len());
    let input = RaiseInput {
        key: NOTIFY_KEY.to_owned(),
        source: NOTIFY_SOURCE.to_owned(),
        kind: String::new(),
        subject: String::new(),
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

async fn tick() -> anyhow::Result<()> {
    let adapters = containers::registered_adapters();
    if adapters.is_empty() {
        debug!("[containers.reconcile] no runtime adapters registered; skipping tick");
        return Ok(());
    }
    let policy = remediation::policy().unwrap_or_else(|e| {
        warn!(
            "[containers.reconcile] could not read remediation policy ({e}); defaulting to notify"
        );
        RemediationPolicy::default()
    });
    let breaker_store = reconciler::default_breaker_store();
    let out = reconcile_pass(policy, adapters, breaker_store.as_ref()).await;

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

#[must_use]
pub fn spawn() -> JoinHandle<()> {
    periodic::spawn(
        periodic::PeriodicSpec {
            name: "containers.reconcile.run",
            initial_delay: Duration::from_secs(15),
            interval: Duration::from_secs(INTERVAL_SECS),
            record: periodic::Record::Every,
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
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct MockAdapter {
        starts: Arc<AtomicUsize>,
    }

    #[orca::seam]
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
            security: container_runtime::ContainerSecurity::default(),
        }
    }

    fn adapters(starts: &Arc<AtomicUsize>) -> Vec<Arc<dyn RuntimeAdapter>> {
        vec![Arc::new(MockAdapter {
            starts: Arc::clone(starts),
        })]
    }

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

    #[test]
    fn a_raise_from_these_tests_cannot_land_in_the_live_store() {
        let db = contract::config::db_path().expect("db path resolves under test");
        assert!(
            db.starts_with(std::env::temp_dir()),
            "reconcile tests must write to the sandbox, got {db:?}"
        );
        if let Some(live) = contract::config::paths::home_state_dir() {
            assert!(!db.starts_with(live), "never the live state dir: {db:?}");
        }
    }
}
