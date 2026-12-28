use std::collections::HashMap;
use std::hash::Hash;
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
}

impl<K: Eq + Hash> BackoffMap<K> {
    #[must_use]
    pub fn new(policy: Backoff) -> Self {
        Self {
            policy,
            entries: HashMap::new(),
        }
    }

    pub fn fail(&mut self, key: K, now: Instant) -> (Duration, bool) {
        self.forget_idle(now);
        let entry = self.entries.entry(key).or_insert(BackoffEntry {
            failures: 0,
            until: now,
        });
        let first = entry.failures == 0;
        entry.failures = entry.failures.saturating_add(1);
        let delay = self.policy.delay(entry.failures);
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
}
