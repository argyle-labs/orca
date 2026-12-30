use std::sync::Arc;
use std::sync::atomic::{AtomicI64, Ordering};
use std::time::Duration;

use anyhow::Result;
use contract::BoxFuture;
use contract::diagnostics::{
    DiagnoseArgs, DiagnosticsProvider, Finding, RepairArgs, RepairOutcome, RepairSpec, Severity,
};
use contract::host_reclaim::HostUsage;
use system::periodic::{self, PeriodicSpec};

use super::policy::{self, ReclaimPolicy};
use super::{ProviderReclaim, run, targets};

pub const PROVIDER_NAME: &str = "reclaim";
pub const REPAIR_ID: &str = "reclaim-apply";
const TICK: Duration = Duration::from_mins(15);
const FIRST_TICK: Duration = Duration::from_mins(10);
const GIB: f64 = 1024.0 * 1024.0 * 1024.0;

static LAST_RUN: AtomicI64 = AtomicI64::new(0);

#[derive::orca_struct(
    no_clone,
    description = "Reclaim findings for this host and its schedule."
)]
pub struct MonitorReport {
    #[orca(
        optional,
        description = "Hours between unattended runs; absent when the host has not opted in."
    )]
    pub schedule_hours: Option<u64>,
    #[orca(
        optional,
        description = "When the policy last ran on its own since the daemon started, unix seconds."
    )]
    pub last_run_at: Option<i64>,
    pub findings: Vec<Finding>,
}

fn repair() -> RepairSpec {
    RepairSpec {
        id: REPAIR_ID.to_owned(),
        description: "Apply the reclaim policy (`orca reclaim apply`).".to_owned(),
        automatic: false,
        privileged: true,
        delegate: None,
    }
}

fn gib(bytes: u64) -> f64 {
    num_traits::ToPrimitive::to_f64(&bytes).unwrap_or(0.0) / GIB
}

fn filesystem_findings(policy: &ReclaimPolicy, usage: &HostUsage) -> Vec<Finding> {
    usage
        .filesystems
        .iter()
        .filter(|fs| fs.total_bytes > 0)
        .filter_map(|fs| {
            let free_pct = fs.available_bytes.saturating_mul(100) / fs.total_bytes;
            let severity = if free_pct < u64::from(policy.crit_free_pct()) {
                Severity::Crit
            } else if free_pct < u64::from(policy.warn_free_pct()) {
                Severity::Warn
            } else {
                return None;
            };
            Some(Finding {
                id: format!("low-free:{}:{}", usage.provider, fs.path),
                provider: PROVIDER_NAME.to_owned(),
                severity,
                title: format!("{} has {free_pct}% free", fs.path),
                detail: format!(
                    "{} ({}) has {:.1} GiB of {:.1} GiB free. Review `orca reclaim plan` and apply it to free engine space.",
                    fs.path,
                    usage.provider,
                    gib(fs.available_bytes),
                    gib(fs.total_bytes)
                ),
                repair: Some(repair()),
            })
        })
        .collect()
}

fn reclaimable_finding(policy: &ReclaimPolicy, plan: &ProviderReclaim) -> Option<Finding> {
    (plan.bytes >= policy.warn_reclaimable()).then(|| Finding {
        id: format!("reclaimable:{}", plan.provider),
        provider: PROVIDER_NAME.to_owned(),
        severity: Severity::Warn,
        title: format!("{:.1} GiB reclaimable on {}", gib(plan.bytes), plan.provider),
        detail: format!(
            "The reclaim policy would remove {} resources and shrink the build cache, freeing about {:.1} GiB ({} more unmeasured).",
            plan.reclaimed.len(),
            gib(plan.bytes),
            plan.unmeasured
        ),
        repair: Some(repair()),
    })
}

#[must_use]
pub fn findings(
    policy: &ReclaimPolicy,
    usage: &[HostUsage],
    plans: &[ProviderReclaim],
) -> Vec<Finding> {
    usage
        .iter()
        .flat_map(|u| filesystem_findings(policy, u))
        .chain(plans.iter().filter_map(|p| reclaimable_finding(policy, p)))
        .collect()
}

pub async fn report(policy: &ReclaimPolicy, provider: Option<&str>) -> Result<MonitorReport> {
    let mut usage = Vec::new();
    for p in targets(provider)? {
        if let Ok(u) = p.usage().await {
            usage.push(u);
        }
    }
    let plans = run(policy, provider, true).await?;
    let last = LAST_RUN.load(Ordering::Relaxed);
    Ok(MonitorReport {
        schedule_hours: policy.schedule_secs().map(|s| s / 3_600),
        last_run_at: (last > 0).then_some(last),
        findings: findings(policy, &usage, &plans),
    })
}

#[derive(Clone, Copy, Debug)]
pub struct ReclaimDiagnostics;

impl DiagnosticsProvider for ReclaimDiagnostics {
    fn name(&self) -> &str {
        PROVIDER_NAME
    }

    fn diagnose(&self, _args: DiagnoseArgs) -> BoxFuture<'_, Result<Vec<Finding>>> {
        Box::pin(async move { Ok(report(&policy::load(), None).await?.findings) })
    }

    fn repair(&self, args: RepairArgs) -> BoxFuture<'_, Result<RepairOutcome>> {
        Box::pin(async move {
            anyhow::ensure!(
                args.repair_id == REPAIR_ID,
                "unknown repair {:?}",
                args.repair_id
            );
            let reports = run(&policy::load(), None, !args.confirm).await?;
            let bytes: u64 = reports.iter().map(|r| r.bytes).sum();
            let verb = if args.confirm { "freed" } else { "would free" };
            Ok(RepairOutcome {
                id: args.repair_id,
                provider: PROVIDER_NAME.to_owned(),
                ok: reports.iter().all(|r| r.error.is_none()),
                message: format!("reclaim {verb} {:.1} GiB", gib(bytes)),
            })
        })
    }
}

#[must_use]
pub fn due(policy: &ReclaimPolicy, last_run: i64, now: i64) -> bool {
    policy
        .schedule_secs()
        .and_then(|s| i64::try_from(s).ok())
        .is_some_and(|interval| now - last_run >= interval)
}

async fn tick() -> Result<()> {
    let policy = policy::load();
    let now = utils::time::now().unix_seconds();
    if !due(&policy, LAST_RUN.load(Ordering::Relaxed), now) {
        return Ok(());
    }
    LAST_RUN.store(now, Ordering::Relaxed);
    let reports = run(&policy, None, false).await?;
    for r in &reports {
        tracing::info!(
            provider = %r.provider,
            removed = r.reclaimed.len(),
            skipped = r.skipped.len(),
            bytes = r.bytes,
            "scheduled reclaim"
        );
    }
    Ok(())
}

pub fn register() {
    contract::diagnostics::register_provider(Arc::new(ReclaimDiagnostics));
    drop(periodic::spawn(
        PeriodicSpec {
            name: "reclaim",
            initial_delay: FIRST_TICK,
            interval: TICK,
            record: system::periodic::Record::Every,
        },
        periodic::boxed(tick),
    ));
}

#[cfg(test)]
mod tests {
    use contract::host_reclaim::HostFilesystem;

    use super::*;

    fn usage(available: u64) -> HostUsage {
        HostUsage {
            provider: "p".to_owned(),
            filesystems: vec![HostFilesystem {
                path: "/data".to_owned(),
                total_bytes: 100,
                used_bytes: 100 - available,
                available_bytes: available,
            }],
            engine: Vec::new(),
        }
    }

    #[test]
    fn free_space_thresholds_grade_findings_and_offer_the_reclaim() {
        let p = ReclaimPolicy::default();
        assert!(findings(&p, &[usage(50)], &[]).is_empty());
        let warn = findings(&p, &[usage(10)], &[]);
        assert_eq!(warn[0].severity, Severity::Warn);
        assert_eq!(
            warn[0].repair.as_ref().map(|r| r.id.as_str()),
            Some(REPAIR_ID)
        );
        assert_eq!(findings(&p, &[usage(2)], &[])[0].severity, Severity::Crit);
    }

    #[test]
    fn a_large_reclaimable_total_is_a_finding() {
        let p = ReclaimPolicy {
            warn_reclaimable_bytes: Some(1_000),
            ..ReclaimPolicy::default()
        };
        let mut plan = ProviderReclaim::new("p", true);
        plan.bytes = 999;
        assert!(findings(&p, &[], std::slice::from_ref(&plan)).is_empty());
        plan.bytes = 1_000;
        assert_eq!(findings(&p, &[], &[plan]).len(), 1);
    }

    #[test]
    fn unattended_runs_are_opt_in() {
        assert!(!due(&ReclaimPolicy::default(), 0, i64::MAX));
        let p = ReclaimPolicy {
            schedule_hours: Some(6),
            ..ReclaimPolicy::default()
        };
        assert!(due(&p, 0, 6 * 3_600));
        assert!(!due(&p, 3_600, 6 * 3_600));
    }
}
