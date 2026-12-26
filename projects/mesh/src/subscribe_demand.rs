use std::sync::atomic::{AtomicI64, AtomicU64, Ordering};
use std::time::Duration;

pub const DEMAND_WINDOW: Duration = Duration::from_secs(15);

pub const FAST_CADENCE: Duration = Duration::from_secs(2);

pub const SLOW_CADENCE: Duration = Duration::from_secs(30);

static LAST_HEARTBEAT_UNIX: AtomicI64 = AtomicI64::new(0);
static HEARTBEATS_SEEN: AtomicU64 = AtomicU64::new(0);

pub fn touch() {
    touch_at(utils::time::now().unix_seconds());
}

fn touch_at(unix: i64) {
    LAST_HEARTBEAT_UNIX.store(unix, Ordering::Relaxed);
    HEARTBEATS_SEEN.fetch_add(1, Ordering::Relaxed);
}

pub fn heartbeats_seen() -> u64 {
    HEARTBEATS_SEEN.load(Ordering::Relaxed)
}

pub fn is_live_at(now_unix: i64, window: Duration) -> bool {
    let last = LAST_HEARTBEAT_UNIX.load(Ordering::Relaxed);
    if last == 0 {
        return false;
    }
    let age = now_unix.saturating_sub(last);
    u64::try_from(age).is_ok_and(|age| age <= window.as_secs())
}

#[must_use]
pub fn is_live() -> bool {
    is_live_at(utils::time::now().unix_seconds(), DEMAND_WINDOW)
}

#[must_use]
pub const fn choose_cadence(has_demand: bool, fast: Duration, slow: Duration) -> Duration {
    if has_demand { fast } else { slow }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    static SERIAL: Mutex<()> = Mutex::new(());

    fn reset_registry() {
        LAST_HEARTBEAT_UNIX.store(0, Ordering::Relaxed);
    }

    #[test]
    fn cold_registry_reports_no_demand() {
        let _g = SERIAL.lock().unwrap();
        reset_registry();
        assert!(!is_live_at(1_000, DEMAND_WINDOW));
    }

    #[test]
    fn heartbeat_within_window_is_live() {
        let _g = SERIAL.lock().unwrap();
        reset_registry();
        touch_at(1_000);
        assert!(is_live_at(1_005, Duration::from_secs(15)));
    }

    #[test]
    fn heartbeat_at_exact_window_is_still_live() {
        let _g = SERIAL.lock().unwrap();
        reset_registry();
        touch_at(1_000);
        assert!(is_live_at(1_015, Duration::from_secs(15)));
    }

    #[test]
    fn heartbeat_past_window_is_not_live() {
        let _g = SERIAL.lock().unwrap();
        reset_registry();
        touch_at(1_000);
        assert!(!is_live_at(1_016, Duration::from_secs(15)));
    }

    #[test]
    fn future_heartbeat_is_treated_as_not_live() {
        let _g = SERIAL.lock().unwrap();
        reset_registry();
        touch_at(2_000);
        assert!(!is_live_at(1_000, Duration::from_secs(15)));
    }

    #[test]
    fn touch_uses_wall_clock_so_is_live_is_true_immediately_after() {
        let _g = SERIAL.lock().unwrap();
        reset_registry();
        touch();
        assert!(is_live());
    }

    #[test]
    fn choose_cadence_prefers_fast_when_demand_live() {
        assert_eq!(
            choose_cadence(true, Duration::from_secs(2), Duration::from_secs(30)),
            Duration::from_secs(2),
        );
    }

    #[test]
    fn choose_cadence_falls_back_to_slow_when_no_demand() {
        assert_eq!(
            choose_cadence(false, Duration::from_secs(2), Duration::from_secs(30)),
            Duration::from_secs(30),
        );
    }
}
