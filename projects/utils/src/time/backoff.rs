use std::collections::HashMap;
use std::hash::{BuildHasher, Hash, RandomState};
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Backoff {
    base: Duration,
    cap: Duration,
    failures: u32,
}

impl Backoff {
    #[must_use]
    pub const fn new(base: Duration, cap: Duration) -> Self {
        Self {
            base,
            cap,
            failures: 0,
        }
    }

    #[must_use]
    pub fn delay(&self, attempt: u32) -> Duration {
        let doublings = attempt.saturating_sub(1).min(31);
        self.base.saturating_mul(1u32 << doublings).min(self.cap)
    }

    pub fn fail(&mut self) -> Duration {
        self.failures = self.failures.saturating_add(1);
        self.delay(self.failures)
    }

    pub const fn reset(&mut self) {
        self.failures = 0;
    }

    #[must_use]
    pub const fn failures(&self) -> u32 {
        self.failures
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct BackoffEntry {
    failures: u32,
    until: Instant,
}

#[derive(Clone, Debug)]
pub struct BackoffMap<K> {
    policy: Backoff,
    entries: HashMap<K, BackoffEntry>,
    jitter: Option<RandomState>,
}

impl<K: Eq + Hash> BackoffMap<K> {
    #[must_use]
    pub fn new(policy: Backoff) -> Self {
        Self {
            policy,
            entries: HashMap::new(),
            jitter: None,
        }
    }

    #[must_use]
    pub fn jittered(policy: Backoff) -> Self {
        Self {
            jitter: Some(RandomState::new()),
            ..Self::new(policy)
        }
    }

    pub fn fail(&mut self, key: K, now: Instant) -> (Duration, bool) {
        self.fail_to(key, now, |failures| failures.saturating_add(1))
    }

    pub fn fail_deterministic(&mut self, key: K, now: Instant) -> (Duration, bool) {
        self.fail_to(key, now, |_| u32::MAX)
    }

    fn fail_to(&mut self, key: K, now: Instant, next: impl FnOnce(u32) -> u32) -> (Duration, bool) {
        self.forget_idle(now);
        let spread = self.jitter.as_ref().map(|s| s.hash_one(&key));
        let entry = self.entries.entry(key).or_insert(BackoffEntry {
            failures: 0,
            until: now,
        });
        let first = entry.failures == 0;
        entry.failures = next(entry.failures);
        let delay = spread.map_or_else(
            || self.policy.delay(entry.failures),
            |seed| {
                jitter(
                    self.policy.delay(entry.failures),
                    seed ^ u64::from(entry.failures),
                )
            },
        );
        entry.until = now.checked_add(delay).unwrap_or(now);
        (delay, first)
    }

    fn forget_idle(&mut self, now: Instant) {
        let idle_for = self.policy.cap;
        self.entries
            .retain(|_, e| now.saturating_duration_since(e.until) < idle_for);
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn forget(&mut self, key: &K) {
        self.entries.remove(key);
    }

    pub fn clear(&mut self) {
        self.entries.clear();
    }

    #[must_use]
    pub fn remaining(&self, key: &K, now: Instant) -> Option<Duration> {
        self.entries
            .get(key)
            .filter(|e| e.until > now)
            .map(|e| e.until.saturating_duration_since(now))
    }

    #[must_use]
    pub fn ready_at(&self, key: &K) -> Option<Instant> {
        self.entries.get(key).map(|e| e.until)
    }
}

fn jitter(delay: Duration, seed: u64) -> Duration {
    let span = u64::try_from(delay.as_nanos() / 4).unwrap_or(u64::MAX);
    let extra = seed.checked_rem(span.saturating_add(1)).unwrap_or(0);
    delay.saturating_add(Duration::from_nanos(extra))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn delay_doubles_from_base_and_stops_at_the_cap() {
        let b = Backoff::new(Duration::from_secs(1), Duration::from_secs(10));
        let delays: Vec<u64> = (1..=6).map(|n| b.delay(n).as_secs()).collect();
        assert_eq!(delays, [1, 2, 4, 8, 10, 10]);
        assert_eq!(b.delay(0), Duration::from_secs(1));
        assert_eq!(b.delay(u32::MAX), Duration::from_secs(10));
    }

    #[test]
    fn next_counts_failures_until_reset() {
        let mut b = Backoff::new(Duration::from_millis(100), Duration::from_secs(1));
        assert_eq!(b.fail(), Duration::from_millis(100));
        assert_eq!(b.fail(), Duration::from_millis(200));
        assert_eq!(b.failures(), 2);
        b.reset();
        assert_eq!(b.fail(), Duration::from_millis(100));
    }

    #[test]
    fn map_tracks_each_key_and_clears_on_success() {
        let mut m = BackoffMap::new(Backoff::new(
            Duration::from_secs(30),
            Duration::from_mins(10),
        ));
        let now = Instant::now();
        assert_eq!(m.fail("a", now), (Duration::from_secs(30), true));
        assert_eq!(m.fail("a", now), (Duration::from_mins(1), false));
        assert_eq!(m.remaining(&"a", now), Some(Duration::from_mins(1)));
        assert_eq!(m.remaining(&"a", now + Duration::from_secs(61)), None);
        assert_eq!(m.remaining(&"b", now), None);
        assert_eq!(m.ready_at(&"a"), Some(now + Duration::from_mins(1)));
        m.forget(&"a");
        assert_eq!(m.fail("a", now), (Duration::from_secs(30), true));
        m.clear();
        assert_eq!(m.remaining(&"a", now), None);
    }

    #[test]
    fn keys_idle_a_full_cap_past_their_window_are_dropped() {
        let cap = Duration::from_mins(10);
        let mut m = BackoffMap::new(Backoff::new(Duration::from_secs(30), cap));
        let now = Instant::now();
        m.fail("gone", now);
        m.fail("stuck", now);
        let retry = now + Duration::from_secs(30);
        assert_eq!(m.fail("stuck", retry), (Duration::from_mins(1), false));
        assert_eq!(m.len(), 2);
        let later = now + Duration::from_secs(30) + cap;
        assert_eq!(m.fail("stuck", later), (Duration::from_mins(2), false));
        assert_eq!(m.len(), 1);
        assert_eq!(m.ready_at(&"gone"), None);
    }

    #[test]
    fn jittered_delays_stay_within_a_quarter_above_the_base_delay() {
        let policy = Backoff::new(Duration::from_secs(30), Duration::from_mins(30));
        let now = Instant::now();
        for peer in 0..64 {
            let mut m = BackoffMap::jittered(policy);
            let (first, _) = m.fail(peer, now);
            assert!(first >= Duration::from_secs(30) && first <= Duration::from_millis(37_500));
            let (second, _) = m.fail(peer, now);
            assert!(second >= Duration::from_mins(1) && second <= Duration::from_secs(75));
        }
    }

    #[test]
    fn jitter_spreads_peers_that_fail_together() {
        let mut m = BackoffMap::jittered(Backoff::new(
            Duration::from_secs(30),
            Duration::from_mins(30),
        ));
        let now = Instant::now();
        let delays: std::collections::HashSet<Duration> =
            (0..16).map(|p| m.fail(p, now).0).collect();
        assert!(delays.len() > 1);
    }

    #[test]
    fn a_deterministic_failure_jumps_straight_to_the_cap() {
        let cap = Duration::from_mins(30);
        let mut m = BackoffMap::new(Backoff::new(Duration::from_secs(30), cap));
        let now = Instant::now();
        assert_eq!(m.fail_deterministic("schema", now), (cap, true));
        assert_eq!(m.fail_deterministic("schema", now), (cap, false));
        assert_eq!(m.remaining(&"schema", now), Some(cap));
    }
}
