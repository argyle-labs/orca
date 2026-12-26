use std::collections::{HashMap, HashSet};
use std::sync::{OnceLock, RwLock};
use std::time::{Duration, Instant};

pub const BACKOFF_BASE: Duration = Duration::from_mins(1);
pub const BACKOFF_MAX: Duration = Duration::from_mins(15);
const DORMANT_STREAK: u32 = 5;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum PeerClass {
    #[default]
    AlwaysOn,
    Wakeable,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReachState {
    Reachable,
    Backoff { until: Instant, streak: u32 },
    Dormant,
    Waking,
    Asleep,
}

#[derive(Clone, Copy, Debug)]
struct PeerReach {
    class: PeerClass,
    state: ReachState,
    consecutive_failures: u32,
    last_ok: Option<Instant>,
    last_change: Instant,
}

impl PeerReach {
    fn new(now: Instant) -> Self {
        Self {
            class: PeerClass::default(),
            state: ReachState::Reachable,
            consecutive_failures: 0,
            last_ok: None,
            last_change: now,
        }
    }

    fn record_probe(&mut self, ok: bool, now: Instant) -> ReachabilityChange {
        if self.state == ReachState::Asleep {
            return ReachabilityChange::default();
        }

        if ok {
            let became_reachable = !matches!(self.state, ReachState::Reachable);
            self.state = ReachState::Reachable;
            self.consecutive_failures = 0;
            self.last_ok = Some(now);
            if became_reachable {
                self.last_change = now;
            }
            return ReachabilityChange {
                became_reachable,
                became_dormant: false,
            };
        }

        self.consecutive_failures = self.consecutive_failures.saturating_add(1);
        let was_dormant = matches!(self.state, ReachState::Dormant);
        if self.consecutive_failures >= DORMANT_STREAK {
            self.state = ReachState::Dormant;
        } else {
            self.state = ReachState::Backoff {
                until: now + backoff_delay(self.consecutive_failures),
                streak: self.consecutive_failures,
            };
        }
        let became_dormant = !was_dormant && matches!(self.state, ReachState::Dormant);
        if became_dormant {
            self.last_change = now;
        }
        ReachabilityChange {
            became_reachable: false,
            became_dormant,
        }
    }
}

fn table() -> &'static RwLock<HashMap<String, PeerReach>> {
    static TABLE: OnceLock<RwLock<HashMap<String, PeerReach>>> = OnceLock::new();
    TABLE.get_or_init(|| RwLock::new(HashMap::new()))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Snapshot {
    pub class: PeerClass,
    pub state: ReachState,
    pub consecutive_failures: u32,
}

impl Snapshot {
    #[must_use]
    pub const fn suppressed(&self) -> bool {
        !matches!(self.state, ReachState::Reachable)
    }
    #[must_use]
    pub const fn dormant(&self) -> bool {
        matches!(self.state, ReachState::Dormant)
    }
}

fn backoff_delay(streak: u32) -> Duration {
    let shift = streak.saturating_sub(1).min(4);
    BACKOFF_BASE.saturating_mul(1u32 << shift).min(BACKOFF_MAX)
}

pub fn set_class(peer_id: &str, class: PeerClass, now: Instant) {
    if let Ok(mut g) = table().write() {
        g.entry(peer_id.to_owned())
            .or_insert_with(|| PeerReach::new(now))
            .class = class;
    }
}

#[must_use]
pub fn should_dial(peer_id: &str, now: Instant) -> bool {
    let Ok(g) = table().read() else { return true };
    g.get(peer_id).is_none_or(|p| match p.state {
        ReachState::Reachable => true,
        ReachState::Backoff { until, .. } => now >= until,
        ReachState::Dormant => {
            p.class == PeerClass::AlwaysOn
                && now.saturating_duration_since(p.last_change) >= BACKOFF_MAX
        }
        ReachState::Waking | ReachState::Asleep => false,
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct ReachabilityChange {
    pub became_reachable: bool,
    pub became_dormant: bool,
}

#[must_use]
pub fn record_probe(peer_id: &str, ok: bool, now: Instant) -> ReachabilityChange {
    let Ok(mut g) = table().write() else {
        return ReachabilityChange::default();
    };
    let outcome = g
        .entry(peer_id.to_owned())
        .or_insert_with(|| PeerReach::new(now))
        .record_probe(ok, now);
    drop(g);
    outcome
}

pub fn mark_waking(peer_id: &str, now: Instant) {
    if let Ok(mut g) = table().write() {
        let p = g
            .entry(peer_id.to_owned())
            .or_insert_with(|| PeerReach::new(now));
        p.state = ReachState::Waking;
        p.last_change = now;
    }
}

pub fn mark_dormant(peer_id: &str, now: Instant) {
    if let Ok(mut g) = table().write() {
        let p = g
            .entry(peer_id.to_owned())
            .or_insert_with(|| PeerReach::new(now));
        p.state = ReachState::Dormant;
        p.last_change = now;
    }
}

pub fn mark_asleep(peer_id: &str, now: Instant) {
    if let Ok(mut g) = table().write() {
        let p = g
            .entry(peer_id.to_owned())
            .or_insert_with(|| PeerReach::new(now));
        p.state = ReachState::Asleep;
        p.consecutive_failures = 0;
        p.last_change = now;
    }
}

#[must_use]
pub fn mark_awake(peer_id: &str, now: Instant) -> bool {
    let Ok(mut g) = table().write() else {
        return false;
    };
    let Some(p) = g.get_mut(peer_id).filter(|p| p.state == ReachState::Asleep) else {
        return false;
    };
    p.state = ReachState::Reachable;
    p.last_ok = Some(now);
    p.last_change = now;
    true
}

#[must_use]
pub fn is_asleep(peer_id: &str) -> bool {
    reachability(peer_id).is_some_and(|s| s.state == ReachState::Asleep)
}

#[must_use]
pub fn reachability(peer_id: &str) -> Option<Snapshot> {
    let g = table().read().ok()?;
    g.get(peer_id).map(|p| Snapshot {
        class: p.class,
        state: p.state,
        consecutive_failures: p.consecutive_failures,
    })
}

pub fn remove(peer_id: &str) {
    if let Ok(mut g) = table().write() {
        g.remove(peer_id);
    }
}

pub fn retain_only<S: std::hash::BuildHasher>(active_peer_ids: &HashSet<String, S>) {
    if let Ok(mut g) = table().write() {
        g.retain(|k, _| active_peer_ids.contains(k));
    }
}

type ReachableHook = Box<dyn Fn(&str) + Send + Sync>;

fn hook() -> &'static RwLock<Option<ReachableHook>> {
    static HOOK: OnceLock<RwLock<Option<ReachableHook>>> = OnceLock::new();
    HOOK.get_or_init(|| RwLock::new(None))
}

pub fn set_on_peer_reachable<F>(f: F)
where
    F: Fn(&str) + Send + Sync + 'static,
{
    if let Ok(mut g) = hook().write() {
        *g = Some(Box::new(f));
    }
}

pub fn notify_reachable(peer_id: &str) {
    if let Ok(g) = hook().read()
        && let Some(f) = g.as_ref()
    {
        f(peer_id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Mutex, MutexGuard};

    fn guard() -> MutexGuard<'static, ()> {
        static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
        LOCK.get_or_init(|| Mutex::new(()))
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn key(base: &str, line: u32) -> String {
        format!("{base}-{line}")
    }

    #[test]
    fn asleep_peer_is_never_dialed_and_probes_do_not_move_it() {
        let _g = guard();
        let p = key("asleep", line!());
        let now = Instant::now();
        mark_asleep(&p, now);
        assert!(is_asleep(&p));
        assert!(!should_dial(&p, now + BACKOFF_MAX * 10));
        assert_eq!(record_probe(&p, false, now), ReachabilityChange::default());
        assert_eq!(record_probe(&p, true, now), ReachabilityChange::default());
        assert!(is_asleep(&p));
    }

    #[test]
    fn awake_returns_an_asleep_peer_to_reachable() {
        let _g = guard();
        let p = key("awake", line!());
        let now = Instant::now();
        assert!(!mark_awake(&p, now));
        mark_asleep(&p, now);
        assert!(mark_awake(&p, now));
        assert!(!is_asleep(&p));
        assert!(should_dial(&p, now));
        assert!(!mark_awake(&p, now));
    }

    #[test]
    fn fresh_peer_is_dialable_and_unknown() {
        let _g = guard();
        let p = key("fresh", line!());
        let now = Instant::now();
        assert!(should_dial(&p, now));
        assert!(reachability(&p).is_none());
    }

    #[test]
    fn failure_arms_backoff_and_suppresses_fast_dial() {
        let _g = guard();
        let p = key("backoff", line!());
        let now = Instant::now();
        let out = record_probe(&p, false, now);
        assert!(!out.became_reachable && !out.became_dormant);
        assert!(!should_dial(&p, now + Duration::from_secs(1)));
        assert!(should_dial(&p, now + BACKOFF_BASE + Duration::from_secs(1)));
        let snap = reachability(&p).unwrap();
        assert!(snap.suppressed() && !snap.dormant());
    }

    #[test]
    fn backoff_widens_exponentially_capped() {
        let _g = guard();
        assert_eq!(backoff_delay(1), Duration::from_mins(1));
        assert_eq!(backoff_delay(2), Duration::from_mins(2));
        assert_eq!(backoff_delay(3), Duration::from_mins(4));
        assert_eq!(backoff_delay(4), Duration::from_mins(8));
        assert_eq!(backoff_delay(5), BACKOFF_MAX);
        assert_eq!(backoff_delay(50), BACKOFF_MAX);
    }

    #[test]
    fn streak_saturation_transitions_to_dormant() {
        let _g = guard();
        let p = key("dormant", line!());
        let now = Instant::now();
        let mut last = ReachabilityChange::default();
        for _ in 0..DORMANT_STREAK {
            last = record_probe(&p, false, now);
        }
        assert!(
            last.became_dormant,
            "saturated streak should become dormant"
        );
        assert!(reachability(&p).unwrap().dormant());
        assert!(!should_dial(&p, now + Duration::from_secs(1)));
        assert!(should_dial(&p, now + BACKOFF_MAX + Duration::from_secs(1)));
    }

    #[test]
    fn dormant_wakeable_is_never_dialed() {
        let _g = guard();
        let p = key("wakeable", line!());
        let now = Instant::now();
        set_class(&p, PeerClass::Wakeable, now);
        for _ in 0..DORMANT_STREAK {
            let _outcome = record_probe(&p, false, now);
        }
        assert!(reachability(&p).unwrap().dormant());
        assert!(!should_dial(&p, now + BACKOFF_MAX * 10));
    }

    #[test]
    fn success_after_failure_flags_down_up_transition() {
        let _g = guard();
        let p = key("recover", line!());
        let now = Instant::now();
        let _outcome = record_probe(&p, false, now);
        let out = record_probe(&p, true, now + Duration::from_secs(5));
        assert!(
            out.became_reachable,
            "recovery must flag the catch-up trigger"
        );
        let out2 = record_probe(&p, true, now + Duration::from_secs(10));
        assert!(!out2.became_reachable);
        assert!(should_dial(&p, now + Duration::from_secs(10)));
    }

    #[test]
    fn success_from_dormant_recovers_and_flags_transition() {
        let _g = guard();
        let p = key("dormant-recover", line!());
        let now = Instant::now();
        for _ in 0..DORMANT_STREAK {
            let _outcome = record_probe(&p, false, now);
        }
        assert!(reachability(&p).unwrap().dormant());
        let out = record_probe(&p, true, now + BACKOFF_MAX);
        assert!(out.became_reachable);
        assert!(!reachability(&p).unwrap().suppressed());
    }

    #[test]
    fn remove_and_retain_only_bound_cardinality() {
        let _g = guard();
        let keep = key("keep", line!());
        let drop_it = key("drop", line!());
        let now = Instant::now();
        let _outcome = record_probe(&keep, false, now);
        let _outcome = record_probe(&drop_it, false, now);
        remove(&drop_it);
        assert!(reachability(&drop_it).is_none());
        assert!(reachability(&keep).is_some());

        let mut live = HashSet::new();
        live.insert(keep.clone());
        retain_only(&live);
        assert!(reachability(&keep).is_some());
    }

    #[test]
    fn notify_reachable_invokes_registered_hook() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicUsize, Ordering};
        let _g = guard();
        let hits = Arc::new(AtomicUsize::new(0));
        let h = Arc::clone(&hits);
        set_on_peer_reachable(move |_peer| {
            h.fetch_add(1, Ordering::SeqCst);
        });
        notify_reachable("some-peer");
        assert_eq!(hits.load(Ordering::SeqCst), 1);
    }
}
