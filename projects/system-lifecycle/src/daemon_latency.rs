use std::time::Duration;

use utils::latency::{LatencySnapshot, Percentiles};

const MIN_SAMPLES: u64 = 20;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LatencyBudget {
    pub request_p95: Duration,
    pub db_lock_wait_p95: Duration,
    pub plugin_restarts: u64,
}

pub const BUDGET: LatencyBudget = LatencyBudget {
    request_p95: Duration::from_millis(500),
    db_lock_wait_p95: Duration::from_millis(200),
    plugin_restarts: 5,
};

#[orca::object(
    copy,
    eq,
    description = "How fast this daemon answers, measured over its most recent requests. A breach of the latency budget also raises a `daemon.slow` remedy."
)]
pub struct DaemonLatency {
    #[orca(description = "Median time to handle one API request, in milliseconds.")]
    pub request_p50_ms: u64,
    #[orca(description = "95th-percentile time to handle one API request, in milliseconds.")]
    pub request_p95_ms: u64,
    #[orca(description = "How many recent requests the request percentiles cover.")]
    pub requests_sampled: u64,
    #[orca(description = "95th-percentile wait for the database write lock, in milliseconds.")]
    pub db_lock_wait_p95_ms: u64,
    #[orca(description = "Plugin processes restarted in the last 10 minutes.")]
    pub plugin_restarts: u64,
}

fn millis(d: Duration) -> u64 {
    u64::try_from(d.as_millis()).unwrap_or(u64::MAX)
}

impl From<LatencySnapshot> for DaemonLatency {
    fn from(s: LatencySnapshot) -> Self {
        Self {
            request_p50_ms: millis(s.request.p50),
            request_p95_ms: millis(s.request.p95),
            requests_sampled: s.request.samples,
            db_lock_wait_p95_ms: millis(s.db_lock_wait.p95),
            plugin_restarts: s.plugin_restarts,
        }
    }
}

fn over(p: Percentiles, budget: Duration) -> Option<Duration> {
    (p.samples >= MIN_SAMPLES && p.p95 > budget).then_some(p.p95)
}

fn breaches(s: &LatencySnapshot, budget: &LatencyBudget) -> Vec<String> {
    let mut out = Vec::new();
    if let Some(p95) = over(s.request, budget.request_p95) {
        out.push(format!(
            "requests take {} ms at p95 (budget {} ms)",
            millis(p95),
            millis(budget.request_p95)
        ));
    }
    if let Some(p95) = over(s.db_lock_wait, budget.db_lock_wait_p95) {
        out.push(format!(
            "database writes wait {} ms for the lock at p95 (budget {} ms)",
            millis(p95),
            millis(budget.db_lock_wait_p95)
        ));
    }
    if s.plugin_restarts > budget.plugin_restarts {
        out.push(format!(
            "{} plugin restarts in 10 minutes (budget {})",
            s.plugin_restarts, budget.plugin_restarts
        ));
    }
    out
}

#[must_use]
pub fn remedies(s: &LatencySnapshot, budget: &LatencyBudget) -> Vec<contract::Remedy> {
    let found = breaches(s, budget);
    if found.is_empty() {
        return Vec::new();
    }
    vec![
        contract::Remedy::new("daemon.slow", "The orca daemon is answering slowly")
            .cause(found.join("; "))
            .action(
                contract::ManualSteps::new("background work is competing with requests")
                    .step(
                        "Find the busy loop",
                        "Repeated warnings in this system's log name the sync, plugin, or audit work that is holding the database lock.",
                    )
                    .command("orca workloads logs list --id <this system>")
                    .step(
                        "Check plugin restarts",
                        "A plugin that keeps restarting shows its load error here; update or remove it.",
                    )
                    .command("orca plugins list")
                    .verify("`orca systems status list --id <this-id>` stops reporting `daemon.slow`"),
            ),
    ]
}

#[must_use]
pub fn current() -> (DaemonLatency, Vec<contract::Remedy>) {
    let snap = utils::latency::snapshot();
    (snap.into(), remedies(&snap, &BUDGET))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pct(samples: u64, p95_ms: u64) -> Percentiles {
        Percentiles {
            samples,
            p50: Duration::from_millis(1),
            p95: Duration::from_millis(p95_ms),
        }
    }

    #[test]
    fn a_daemon_inside_its_budget_raises_nothing() {
        let s = LatencySnapshot {
            request: pct(500, 40),
            db_lock_wait: pct(500, 5),
            plugin_restarts: 1,
        };
        assert!(remedies(&s, &BUDGET).is_empty());
    }

    #[test]
    fn each_breach_is_named_in_one_slow_daemon_remedy() {
        let s = LatencySnapshot {
            request: pct(500, 2_000),
            db_lock_wait: pct(500, 900),
            plugin_restarts: 12,
        };
        let found = remedies(&s, &BUDGET);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].id, "daemon.slow");
        let cause = found[0].cause.as_deref().unwrap();
        assert!(cause.contains("2000 ms at p95"), "{cause}");
        assert!(cause.contains("900 ms for the lock"), "{cause}");
        assert!(cause.contains("12 plugin restarts"), "{cause}");
        assert!(!found[0].actions.is_empty());
    }

    #[test]
    fn too_few_samples_never_breach() {
        let s = LatencySnapshot {
            request: pct(3, 5_000),
            db_lock_wait: pct(0, 0),
            plugin_restarts: 0,
        };
        assert!(remedies(&s, &BUDGET).is_empty());
    }

    #[test]
    fn the_report_carries_milliseconds() {
        let s = LatencySnapshot {
            request: pct(42, 250),
            db_lock_wait: pct(10, 7),
            plugin_restarts: 2,
        };
        let l = DaemonLatency::from(s);
        assert_eq!(
            (l.request_p50_ms, l.request_p95_ms, l.requests_sampled),
            (1, 250, 42)
        );
        assert_eq!((l.db_lock_wait_p95_ms, l.plugin_restarts), (7, 2));
    }
}
