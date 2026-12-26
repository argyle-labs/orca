use std::collections::{HashMap, HashSet};
use std::sync::{Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

const TTL_MS: u64 = 60_000;

const SUSTAINED_FAIL_MS: u64 = 900_000;

#[derive(Debug, Clone, Default)]
struct Route {
    last_success_ms: Option<u64>,
    consecutive_failures: u32,
    first_fail_ms: Option<u64>,
    notified: bool,
}

type RouteCache = HashMap<(String, String), Route>;

fn cache() -> &'static Mutex<RouteCache> {
    static CACHE: OnceLock<Mutex<RouteCache>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn lock_cache() -> std::sync::MutexGuard<'static, RouteCache> {
    cache()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

pub fn record_success(peer_id: &str, addr: &str) {
    let now = now_ms();
    let mut g = lock_cache();
    let r = g.entry((peer_id.to_owned(), addr.to_owned())).or_default();
    r.last_success_ms = Some(now);
    r.consecutive_failures = 0;
    r.first_fail_ms = None;
    r.notified = false;
    drop(g);
}

pub fn record_failure(peer_id: &str, addr: &str) {
    let now = now_ms();
    let mut g = lock_cache();
    let r = g.entry((peer_id.to_owned(), addr.to_owned())).or_default();
    r.consecutive_failures = r.consecutive_failures.saturating_add(1);
    r.first_fail_ms.get_or_insert(now);
    drop(g);
}

fn rank(g: &HashMap<(String, String), Route>, peer_id: &str, addr: &str, now: u64) -> u8 {
    match g.get(&(peer_id.to_owned(), addr.to_owned())) {
        Some(r)
            if r.last_success_ms
                .is_some_and(|t| now.saturating_sub(t) <= TTL_MS) =>
        {
            0
        }
        Some(r) if r.consecutive_failures > 0 => 2,
        _ => 1,
    }
}

pub fn reorder(peer_id: &str, targets: &mut [String]) {
    if targets.len() < 2 {
        return;
    }
    let now = now_ms();
    let g = lock_cache();
    targets.sort_by_key(|addr| rank(&g, peer_id, addr, now));
}

#[must_use]
pub fn last_reached(peer_id: &str) -> Option<String> {
    let now = now_ms();
    let g = lock_cache();
    g.iter()
        .filter(|((p, _), r)| p == peer_id && r.consecutive_failures == 0)
        .filter_map(|((_, addr), r)| r.last_success_ms.map(|t| (t, addr)))
        .filter(|(t, _)| now.saturating_sub(*t) <= TTL_MS)
        .max_by_key(|(t, _)| *t)
        .map(|(_, addr)| addr.clone())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StaleRoute {
    pub addr: String,
    pub minutes_down: u64,
    pub consecutive_failures: u32,
}

#[must_use]
pub fn take_stale_routes(peer_id: &str) -> Vec<StaleRoute> {
    let now = now_ms();
    let mut out = Vec::new();
    let mut g = lock_cache();
    for ((pid, addr), r) in g.iter_mut() {
        if pid != peer_id || r.notified {
            continue;
        }
        let Some(first_fail) = r.first_fail_ms else {
            continue;
        };
        let fresh_success = r.last_success_ms.is_some_and(|s| s >= first_fail);
        if fresh_success {
            continue;
        }
        let down = now.saturating_sub(first_fail);
        if down >= SUSTAINED_FAIL_MS {
            r.notified = true;
            out.push(StaleRoute {
                addr: addr.clone(),
                minutes_down: down / 60_000,
                consecutive_failures: r.consecutive_failures,
            });
        }
    }
    drop(g);
    out
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KnownDown {
    pub down_since_ms: u64,
    pub consecutive_failures: u32,
}

enum RouteCheck {
    Down(u64, u32),
    Reachable,
    Unknown,
}

fn check_route(r: &Route, now: u64) -> RouteCheck {
    let fresh_success = r
        .last_success_ms
        .is_some_and(|t| now.saturating_sub(t) <= TTL_MS);
    if fresh_success || r.consecutive_failures == 0 {
        return RouteCheck::Reachable;
    }
    r.first_fail_ms.map_or(RouteCheck::Unknown, |first_fail| {
        RouteCheck::Down(first_fail, r.consecutive_failures)
    })
}

#[must_use]
pub fn known_down(peer_id: &str, current_addresses: &[String]) -> Option<KnownDown> {
    let now = now_ms();
    let g = lock_cache();
    if current_addresses.is_empty() {
        return known_down_from_cache(&g, peer_id, now);
    }
    let mut down_since_ms: Option<u64> = None;
    let mut consecutive_failures = 0u32;
    for addr in current_addresses {
        let r = g.get(&(peer_id.to_owned(), addr.clone()))?;
        match check_route(r, now) {
            RouteCheck::Reachable => return None,
            RouteCheck::Unknown => {}
            RouteCheck::Down(first_fail, failures) => {
                down_since_ms = Some(down_since_ms.map_or(first_fail, |d| d.min(first_fail)));
                consecutive_failures = consecutive_failures.max(failures);
            }
        }
    }
    drop(g);
    down_since_ms.map(|down_since_ms| KnownDown {
        down_since_ms,
        consecutive_failures,
    })
}

fn known_down_from_cache(g: &RouteCache, peer_id: &str, now: u64) -> Option<KnownDown> {
    let mut down_since_ms: Option<u64> = None;
    let mut consecutive_failures = 0u32;
    for ((pid, _), r) in g {
        if pid != peer_id {
            continue;
        }
        match check_route(r, now) {
            RouteCheck::Reachable => return None,
            RouteCheck::Unknown => {}
            RouteCheck::Down(first_fail, failures) => {
                down_since_ms = Some(down_since_ms.map_or(first_fail, |d| d.min(first_fail)));
                consecutive_failures = consecutive_failures.max(failures);
            }
        }
    }
    down_since_ms.map(|down_since_ms| KnownDown {
        down_since_ms,
        consecutive_failures,
    })
}

pub fn retain_peers<S: std::hash::BuildHasher>(active: &HashSet<String, S>) {
    let mut g = lock_cache();
    g.retain(|(pid, _), _| active.contains(pid));
}

pub fn forget_peer(peer_id: &str) {
    let mut g = lock_cache();
    g.retain(|(pid, _), _| pid != peer_id);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn success_ranks_before_neutral_before_failing() {
        let p = "peer-rank";
        record_success(p, "good");
        record_failure(p, "bad");
        let mut targets = vec!["bad".to_owned(), "neutral".to_owned(), "good".to_owned()];
        reorder(p, &mut targets);
        assert_eq!(targets, vec!["good", "neutral", "bad"]);
    }

    #[test]
    fn reorder_is_stable_within_a_tier() {
        let p = "peer-stable";
        let mut targets = vec!["a".to_owned(), "b".to_owned(), "c".to_owned()];
        reorder(p, &mut targets);
        assert_eq!(targets, vec!["a", "b", "c"]);
    }

    #[test]
    fn success_clears_failing_streak() {
        let p = "peer-clear";
        record_failure(p, "x");
        record_failure(p, "x");
        record_success(p, "x");
        let mut targets = vec!["x".to_owned(), "y".to_owned()];
        reorder(p, &mut targets);
        assert_eq!(targets, vec!["x", "y"]);
        assert!(take_stale_routes(p).is_empty());
    }

    #[test]
    fn stale_route_reported_once_after_sustained_failure() {
        let p = "peer-stale";
        let addr = "dead".to_owned();
        {
            let mut g = cache().lock().unwrap();
            g.insert(
                (p.to_owned(), addr),
                Route {
                    last_success_ms: None,
                    consecutive_failures: 20,
                    first_fail_ms: Some(now_ms().saturating_sub(SUSTAINED_FAIL_MS + 1000)),
                    notified: false,
                },
            );
        }
        let first = take_stale_routes(p);
        assert_eq!(first.len(), 1);
        assert_eq!(first[0].addr, "dead");
        assert!(first[0].minutes_down >= 15);
        assert!(take_stale_routes(p).is_empty());
    }

    #[test]
    fn fresh_failure_not_yet_stale() {
        let p = "peer-fresh-fail";
        record_failure(p, "z");
        assert!(take_stale_routes(p).is_empty());
    }

    #[test]
    fn retain_peers_drops_absent_peers() {
        let keep = "peer-retain-keep";
        let gone = "peer-retain-drop";
        record_failure(keep, "a");
        record_failure(gone, "b");
        let active: HashSet<String> = std::iter::once(keep.to_owned()).collect();
        retain_peers(&active);
        let g = cache().lock().unwrap();
        assert!(g.contains_key(&(keep.to_owned(), "a".to_owned())));
        assert!(!g.contains_key(&(gone.to_owned(), "b".to_owned())));
        drop(g);
    }

    #[test]
    fn known_down_is_none_for_a_never_dialed_peer() {
        let p = "peer-known-down-unseen";
        assert_eq!(known_down(p, &[]), None);
    }

    #[test]
    fn known_down_is_none_with_a_recent_success_despite_an_old_failure() {
        let p = "peer-known-down-recent-success";
        let addr = "a".to_owned();
        {
            let mut g = cache().lock().unwrap();
            g.insert(
                (p.to_owned(), addr),
                Route {
                    last_success_ms: Some(now_ms()),
                    consecutive_failures: 3,
                    first_fail_ms: Some(now_ms().saturating_sub(SUSTAINED_FAIL_MS)),
                    notified: false,
                },
            );
        }
        assert_eq!(known_down(p, &[]), None);
    }

    #[test]
    fn known_down_is_some_for_a_failing_streak_past_ttl() {
        let p = "peer-known-down-failing";
        let addr = "a".to_owned();
        let first_fail = now_ms().saturating_sub(TTL_MS + 5_000);
        {
            let mut g = cache().lock().unwrap();
            g.insert(
                (p.to_owned(), addr),
                Route {
                    last_success_ms: None,
                    consecutive_failures: 4,
                    first_fail_ms: Some(first_fail),
                    notified: false,
                },
            );
        }
        let down = known_down(p, &[]).expect("expected known-down");
        assert_eq!(down.down_since_ms, first_fail);
        assert_eq!(down.consecutive_failures, 4);
    }

    #[test]
    fn known_down_is_some_when_every_current_address_is_cached_and_failing() {
        let p = "peer-known-down-all-current-failing";
        let addr_a = "a".to_owned();
        let addr_b = "b".to_owned();
        let first_fail = now_ms().saturating_sub(TTL_MS + 5_000);
        {
            let mut g = cache().lock().unwrap();
            g.insert(
                (p.to_owned(), addr_a.clone()),
                Route {
                    last_success_ms: None,
                    consecutive_failures: 4,
                    first_fail_ms: Some(first_fail),
                    notified: false,
                },
            );
            g.insert(
                (p.to_owned(), addr_b.clone()),
                Route {
                    last_success_ms: None,
                    consecutive_failures: 2,
                    first_fail_ms: Some(first_fail + 1_000),
                    notified: false,
                },
            );
        }
        let down = known_down(p, &[addr_a, addr_b]).expect("expected known-down");
        assert_eq!(down.down_since_ms, first_fail);
        assert_eq!(down.consecutive_failures, 4);
    }

    #[test]
    fn known_down_is_none_when_a_current_address_has_never_been_dialed() {
        let p = "peer-known-down-untried-address";
        let stale = "stale".to_owned();
        let untried = "untried".to_owned();
        {
            let mut g = cache().lock().unwrap();
            g.insert(
                (p.to_owned(), stale.clone()),
                Route {
                    last_success_ms: None,
                    consecutive_failures: 4,
                    first_fail_ms: Some(now_ms().saturating_sub(TTL_MS + 5_000)),
                    notified: false,
                },
            );
        }
        assert_eq!(known_down(p, &[stale, untried]), None);
    }

    #[test]
    fn known_down_skips_a_route_that_violates_the_first_fail_invariant() {
        let p = "peer-known-down-invariant-violation";
        let addr = "a".to_owned();
        {
            let mut g = cache().lock().unwrap();
            g.insert(
                (p.to_owned(), addr.clone()),
                Route {
                    last_success_ms: None,
                    consecutive_failures: 4,
                    first_fail_ms: None,
                    notified: false,
                },
            );
        }
        assert_eq!(known_down(p, std::slice::from_ref(&addr)), None);
        assert_eq!(known_down(p, &[]), None);
    }

    #[test]
    fn last_reached_is_the_latest_working_address() {
        let peer = "last-reached-peer";
        assert_eq!(last_reached(peer), None);
        record_success(peer, "10.0.0.9");
        record_failure(peer, "10.0.0.9");
        assert_eq!(last_reached(peer), None);
        record_success(peer, "10.0.0.8");
        assert_eq!(last_reached(peer).as_deref(), Some("10.0.0.8"));
        forget_peer(peer);
    }

    #[test]
    fn forget_peer_drops_all_its_routes() {
        let p = "peer-forget";
        record_failure(p, "a");
        record_success(p, "b");
        forget_peer(p);
        let g = cache().lock().unwrap();
        assert!(!g.keys().any(|(pid, _)| pid == p));
        drop(g);
    }
}
