use std::collections::HashMap;
use std::fmt::Debug;
use std::hash::Hash;
use std::sync::{Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant};

const MAX_ENTRIES: usize = 4096;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct RepeatWindow {
    opened: Instant,
    held: u64,
}

#[derive(Clone, Debug)]
pub struct RepeatThrottle<K> {
    window: Duration,
    cap: usize,
    entries: HashMap<K, RepeatWindow>,
    last_sweep: Option<Instant>,
}

impl<K: Eq + Hash + Clone + Debug> RepeatThrottle<K> {
    #[must_use]
    pub fn new(window: Duration) -> Self {
        Self::bounded(window, MAX_ENTRIES)
    }

    #[must_use]
    pub fn bounded(window: Duration, cap: usize) -> Self {
        Self {
            window,
            cap: cap.max(1),
            entries: HashMap::new(),
            last_sweep: None,
        }
    }

    pub fn admit(&mut self, key: K, count: u64, now: Instant) -> Option<u64> {
        self.evict_closed(&key, now);
        match self.entries.get_mut(&key) {
            Some(w) if now.saturating_duration_since(w.opened) < self.window => {
                w.held = w.held.saturating_add(count);
                None
            }
            Some(w) => {
                let total = w.held.saturating_add(count);
                *w = RepeatWindow {
                    opened: now,
                    held: 0,
                };
                Some(total)
            }
            None => {
                self.evict_oldest_beyond_cap();
                self.entries.insert(
                    key,
                    RepeatWindow {
                        opened: now,
                        held: 0,
                    },
                );
                Some(count)
            }
        }
    }

    fn evict_closed(&mut self, keep: &K, now: Instant) {
        let window = self.window;
        if self
            .last_sweep
            .is_some_and(|at| now.saturating_duration_since(at) < window)
        {
            return;
        }
        self.last_sweep = Some(now);
        self.entries.retain(|k, w| {
            let open = k == keep || now.saturating_duration_since(w.opened) < window;
            if !open {
                report_eviction(k, w.held);
            }
            open
        });
    }

    fn evict_oldest_beyond_cap(&mut self) {
        while self.entries.len() >= self.cap {
            let Some(oldest) = self
                .entries
                .iter()
                .min_by_key(|(_, w)| w.opened)
                .map(|(k, _)| k.clone())
            else {
                return;
            };
            if let Some(w) = self.entries.remove(&oldest) {
                report_eviction(&oldest, w.held);
            }
        }
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

fn report_eviction<K: Debug>(key: &K, held: u64) {
    if held > 0 {
        tracing::warn!(key = ?key, suppressed = held, "repeat throttle dropped a window with suppressed events");
    }
}

#[derive(Debug)]
pub struct SharedRepeatThrottle<K> {
    window: Duration,
    inner: OnceLock<Mutex<RepeatThrottle<K>>>,
}

impl<K: Eq + Hash + Clone + Debug> SharedRepeatThrottle<K> {
    #[must_use]
    pub const fn new(window: Duration) -> Self {
        Self {
            window,
            inner: OnceLock::new(),
        }
    }

    pub fn admit(&self, key: K, count: u64, now: Instant) -> Option<u64> {
        self.inner
            .get_or_init(|| Mutex::new(RepeatThrottle::new(self.window)))
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .admit(key, count, now)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_first_event_passes_and_repeats_are_held_until_the_window_closes() {
        let mut t = RepeatThrottle::new(Duration::from_mins(5));
        let now = Instant::now();
        assert_eq!(t.admit("rejected", 3, now), Some(3));
        assert_eq!(t.admit("rejected", 2, now + Duration::from_secs(1)), None);
        assert_eq!(t.admit("rejected", 4, now + Duration::from_mins(1)), None);
        assert_eq!(
            t.admit("rejected", 1, now + Duration::from_mins(5)),
            Some(7)
        );
        assert_eq!(t.admit("rejected", 1, now + Duration::from_mins(6)), None);
    }

    #[test]
    fn keys_are_throttled_independently() {
        let mut t = RepeatThrottle::new(Duration::from_mins(5));
        let now = Instant::now();
        assert_eq!(t.admit("a", 1, now), Some(1));
        assert_eq!(t.admit("b", 1, now), Some(1));
        assert_eq!(t.admit("a", 1, now), None);
    }

    #[test]
    fn closed_windows_are_dropped_even_with_held_counts() {
        let mut t = RepeatThrottle::new(Duration::from_secs(10));
        let now = Instant::now();
        t.admit("quiet", 1, now);
        t.admit("held", 1, now);
        t.admit("held", 5, now);
        let later = now + Duration::from_mins(1);
        assert_eq!(t.admit("other", 1, later), Some(1));
        assert_eq!(t.len(), 1);
        assert_eq!(t.admit("held", 1, later), Some(1));
    }

    #[test]
    fn closed_windows_are_swept_at_most_once_per_window() {
        let mut t = RepeatThrottle::new(Duration::from_secs(10));
        let now = Instant::now();
        t.admit("a", 1, now);
        t.admit("b", 1, now + Duration::from_secs(9));
        t.admit("c", 1, now + Duration::from_secs(11));
        assert_eq!(t.len(), 2);
        t.admit("d", 1, now + Duration::from_secs(20));
        assert_eq!(t.len(), 3);
        t.admit("e", 1, now + Duration::from_secs(21));
        assert_eq!(t.len(), 2);
    }

    #[test]
    fn the_entry_cap_evicts_the_oldest_window() {
        let mut t = RepeatThrottle::bounded(Duration::from_mins(5), 3);
        let now = Instant::now();
        for (n, key) in (0u64..).zip(["a", "b", "c", "d"]) {
            t.admit(key, 1, now + Duration::from_secs(n));
        }
        assert_eq!(t.len(), 3);
        assert_eq!(t.admit("a", 1, now + Duration::from_secs(5)), Some(1));
        assert_eq!(t.admit("d", 1, now + Duration::from_secs(5)), None);
    }

    #[test]
    fn the_shared_throttle_admits_like_the_inner_one() {
        static SHARED: SharedRepeatThrottle<&str> =
            SharedRepeatThrottle::new(Duration::from_mins(1));
        let now = Instant::now();
        assert_eq!(SHARED.admit("k", 2, now), Some(2));
        assert_eq!(SHARED.admit("k", 3, now), None);
        assert_eq!(SHARED.admit("k", 1, now + Duration::from_mins(1)), Some(4));
    }
}
