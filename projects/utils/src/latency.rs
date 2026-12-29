use std::collections::VecDeque;
use std::sync::{LazyLock, Mutex, PoisonError};
use std::time::{Duration, Instant};

const SAMPLES_KEPT: usize = 1024;

pub const CHURN_WINDOW: Duration = Duration::from_mins(10);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Probe {
    Request,
    DbLockWait,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Percentiles {
    pub samples: u64,
    pub p50: Duration,
    pub p95: Duration,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LatencySnapshot {
    pub request: Percentiles,
    pub db_lock_wait: Percentiles,
    pub plugin_restarts: u64,
}

#[derive(Debug, Default)]
pub struct Recorder {
    request: Mutex<VecDeque<Duration>>,
    db_lock_wait: Mutex<VecDeque<Duration>>,
    restarts: Mutex<VecDeque<Instant>>,
}

impl Recorder {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    const fn samples(&self, probe: Probe) -> &Mutex<VecDeque<Duration>> {
        match probe {
            Probe::Request => &self.request,
            Probe::DbLockWait => &self.db_lock_wait,
        }
    }

    pub fn record(&self, probe: Probe, took: Duration) {
        let mut ring = self
            .samples(probe)
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if ring.len() >= SAMPLES_KEPT {
            ring.pop_front();
        }
        ring.push_back(took);
    }

    pub fn note_plugin_restart(&self, now: Instant) {
        let mut restarts = self.restarts.lock().unwrap_or_else(PoisonError::into_inner);
        forget_before(&mut restarts, now);
        restarts.push_back(now);
    }

    #[must_use]
    pub fn snapshot(&self, now: Instant) -> LatencySnapshot {
        let plugin_restarts = {
            let mut restarts = self.restarts.lock().unwrap_or_else(PoisonError::into_inner);
            forget_before(&mut restarts, now);
            u64::try_from(restarts.len()).unwrap_or(u64::MAX)
        };
        LatencySnapshot {
            request: self.percentiles(Probe::Request),
            db_lock_wait: self.percentiles(Probe::DbLockWait),
            plugin_restarts,
        }
    }

    fn percentiles(&self, probe: Probe) -> Percentiles {
        let mut sorted: Vec<Duration> = self
            .samples(probe)
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .copied()
            .collect();
        sorted.sort_unstable();
        Percentiles {
            samples: u64::try_from(sorted.len()).unwrap_or(u64::MAX),
            p50: rank(&sorted, 50),
            p95: rank(&sorted, 95),
        }
    }
}

fn forget_before(restarts: &mut VecDeque<Instant>, now: Instant) {
    while restarts
        .front()
        .is_some_and(|t| now.saturating_duration_since(*t) >= CHURN_WINDOW)
    {
        restarts.pop_front();
    }
}

fn rank(sorted: &[Duration], pct: usize) -> Duration {
    let last = sorted.len().saturating_sub(1);
    sorted
        .get(last.saturating_mul(pct) / 100)
        .copied()
        .unwrap_or_default()
}

static DAEMON: LazyLock<Recorder> = LazyLock::new(Recorder::new);

pub fn record(probe: Probe, took: Duration) {
    DAEMON.record(probe, took);
}

pub fn note_plugin_restart() {
    DAEMON.note_plugin_restart(Instant::now());
}

#[must_use]
pub fn snapshot() -> LatencySnapshot {
    DAEMON.snapshot(Instant::now())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    #[test]
    fn percentiles_rank_the_recorded_samples() {
        let r = Recorder::new();
        for n in 1..=100 {
            r.record(Probe::Request, ms(n));
        }
        let snap = r.snapshot(Instant::now());
        assert_eq!(snap.request.samples, 100);
        assert_eq!(snap.request.p50, ms(50));
        assert_eq!(snap.request.p95, ms(95));
        assert_eq!(snap.db_lock_wait, Percentiles::default());
    }

    #[test]
    fn only_the_newest_samples_are_kept() {
        let r = Recorder::new();
        for _ in 0..SAMPLES_KEPT {
            r.record(Probe::DbLockWait, ms(900));
        }
        for _ in 0..SAMPLES_KEPT {
            r.record(Probe::DbLockWait, ms(1));
        }
        let snap = r.snapshot(Instant::now());
        assert_eq!(snap.db_lock_wait.samples, 1024);
        assert_eq!(snap.db_lock_wait.p95, ms(1));
    }

    #[test]
    fn plugin_restarts_count_only_inside_the_churn_window() {
        let r = Recorder::new();
        let now = Instant::now();
        r.note_plugin_restart(now);
        r.note_plugin_restart(now + Duration::from_mins(1));
        assert_eq!(r.snapshot(now + Duration::from_mins(2)).plugin_restarts, 2);
        assert_eq!(r.snapshot(now + Duration::from_mins(10)).plugin_restarts, 1);
        assert_eq!(r.snapshot(now + Duration::from_mins(12)).plugin_restarts, 0);
    }
}
