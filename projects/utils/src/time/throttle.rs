use std::collections::HashMap;
use std::hash::Hash;
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Window {
    opened: Instant,
    held: u64,
}

#[derive(Clone, Debug)]
pub struct Throttle<K> {
    window: Duration,
    entries: HashMap<K, Window>,
}

impl<K: Eq + Hash> Throttle<K> {
    #[must_use]
    pub fn new(window: Duration) -> Self {
        Self {
            window,
            entries: HashMap::new(),
        }
    }

    pub fn admit(&mut self, key: K, count: u64, now: Instant) -> Option<u64> {
        let window = self.window;
        self.entries
            .retain(|_, w| w.held > 0 || now.saturating_duration_since(w.opened) < window);
        match self.entries.get_mut(&key) {
            Some(w) if now.saturating_duration_since(w.opened) < window => {
                w.held = w.held.saturating_add(count);
                None
            }
            Some(w) => {
                let total = w.held.saturating_add(count);
                *w = Window {
                    opened: now,
                    held: 0,
                };
                Some(total)
            }
            None => {
                self.entries.insert(
                    key,
                    Window {
                        opened: now,
                        held: 0,
                    },
                );
                Some(count)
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_first_event_passes_and_repeats_are_held_until_the_window_closes() {
        let mut t = Throttle::new(Duration::from_mins(5));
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
        let mut t = Throttle::new(Duration::from_mins(5));
        let now = Instant::now();
        assert_eq!(t.admit("a", 1, now), Some(1));
        assert_eq!(t.admit("b", 1, now), Some(1));
        assert_eq!(t.admit("a", 1, now), None);
    }

    #[test]
    fn quiet_keys_are_dropped_but_held_counts_survive() {
        let mut t = Throttle::new(Duration::from_secs(10));
        let now = Instant::now();
        t.admit("quiet", 1, now);
        t.admit("held", 1, now);
        t.admit("held", 5, now);
        let later = now + Duration::from_mins(1);
        assert_eq!(t.admit("other", 1, later), Some(1));
        assert_eq!(t.len(), 2);
        assert_eq!(t.admit("held", 1, later), Some(6));
    }
}
