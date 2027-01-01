//! Automatic sleep, for members whose policy opts in with
//! `sleepAfterIdleSecs`, and the announcements around every sleep however it
//! was started.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::Result;
use futures::StreamExt;

use super::keep_awake;
use super::provider::{InhibitMode, Inhibitor, InhibitorDenied, PowerProvider};
use crate::power_state::{PowerState, WakeTarget};
use system::periodic::{self, PeriodicSpec};

const TICK_INTERVAL: Duration = Duration::from_mins(1);
const ANNOUNCER_RESTART: Duration = Duration::from_secs(5);
const DELAY_REASON: &str = "orca: tell the mesh";
const WAKE_PATH_RECHECK: Duration = Duration::from_mins(5);

/// Automatic sleep waits on this: without the announcer nothing tells the mesh
/// on resume, and the member would stay fenced off.
#[cfg(not(test))]
static ANNOUNCER_ALIVE: AtomicBool = AtomicBool::new(false);

#[cfg(not(test))]
fn announcer_alive() -> bool {
    ANNOUNCER_ALIVE.load(Ordering::SeqCst)
}

#[cfg(not(test))]
fn set_announcer_alive(alive: bool) {
    ANNOUNCER_ALIVE.store(alive, Ordering::SeqCst);
}

// Per test thread, so one test's announcer never gates another test's sleep.
#[cfg(test)]
thread_local! {
    static ANNOUNCER_ALIVE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

#[cfg(test)]
fn announcer_alive() -> bool {
    ANNOUNCER_ALIVE.get()
}

#[cfg(test)]
fn set_announcer_alive(alive: bool) {
    ANNOUNCER_ALIVE.set(alive);
}

/// When this member last started or resumed: a machine woken over the network
/// gets a full idle period before it can sleep again.
static AWAKE_SINCE_UNIX: AtomicI64 = AtomicI64::new(0);

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Decision {
    Sleep,
    Stay(String),
}

pub struct Inputs<'a> {
    pub sleep_after_idle: Option<Duration>,
    pub work: &'a [String],
    /// `None` while the person at the machine is using it.
    pub user_idle_since: Option<SystemTime>,
    pub orca_active_unix: i64,
    pub awake_since_unix: i64,
    pub now: SystemTime,
}

fn unix(t: SystemTime) -> i64 {
    t.duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}

#[must_use]
pub fn decide(i: &Inputs<'_>) -> Decision {
    let Some(threshold) = i.sleep_after_idle else {
        return Decision::Stay("sleepAfterIdleSecs is not set".into());
    };
    if !i.work.is_empty() {
        return Decision::Stay(format!("orca is working: {}", i.work.join(", ")));
    }
    let Some(user_idle_since) = i.user_idle_since else {
        return Decision::Stay("someone is using it".into());
    };
    let idle_since = unix(user_idle_since)
        .max(i.orca_active_unix)
        .max(i.awake_since_unix);
    let idle_for = unix(i.now).saturating_sub(idle_since).max(0) as u64;
    if idle_for < threshold.as_secs() {
        return Decision::Stay(format!("idle {idle_for}s of {}s", threshold.as_secs()));
    }
    Decision::Sleep
}

/// What orca itself is doing, read from the daemon's process-wide state.
struct OrcaActivity {
    announcer_alive: bool,
    work: Vec<String>,
    active_unix: i64,
    awake_since_unix: i64,
}

fn orca_activity() -> OrcaActivity {
    OrcaActivity {
        announcer_alive: announcer_alive(),
        work: keep_awake::work(),
        active_unix: keep_awake::last_activity_unix(),
        awake_since_unix: AWAKE_SINCE_UNIX.load(Ordering::Relaxed),
    }
}

#[derive(Default)]
struct WakePathGate {
    refusal: Option<String>,
    armed: Option<Vec<String>>,
    recheck_at: Option<std::time::Instant>,
}

impl WakePathGate {
    fn holds(&self, armed: Option<&[String]>, now: std::time::Instant) -> bool {
        self.refusal.is_some()
            && self.armed.as_deref() == armed
            && self.recheck_at.is_some_and(|at| now < at)
    }

    fn refuse(&mut self, reason: String, armed: Option<Vec<String>>, now: std::time::Instant) {
        if self.refusal.as_ref() == Some(&reason) {
            tracing::debug!("[power] idle sleep still skipped: {reason}");
        } else {
            tracing::warn!("[power] idle sleep skipped: {reason}");
        }
        self.refusal = Some(reason);
        self.armed = armed;
        self.recheck_at = Some(now + WAKE_PATH_RECHECK);
    }
}

async fn tick(
    provider: Arc<dyn PowerProvider>,
    gate: Arc<tokio::sync::Mutex<WakePathGate>>,
) -> Result<()> {
    let sleep_after_idle = super::policy::resolve()?.config.sleep_after_idle();
    let mut gate = gate.lock().await;
    sleep_if_idle(
        provider.as_ref(),
        sleep_after_idle,
        orca_activity(),
        &mut gate,
    )
    .await
}

async fn sleep_if_idle(
    provider: &dyn PowerProvider,
    sleep_after_idle: Option<Duration>,
    orca: OrcaActivity,
    gate: &mut WakePathGate,
) -> Result<()> {
    if sleep_after_idle.is_none() {
        return Ok(());
    }
    if !orca.announcer_alive {
        tracing::warn!("[power] not sleeping: the sleep announcer is not running");
        return Ok(());
    }
    let decision = decide(&Inputs {
        sleep_after_idle,
        work: &orca.work,
        user_idle_since: provider.idle_since().await?,
        orca_active_unix: orca.active_unix,
        awake_since_unix: orca.awake_since_unix,
        now: SystemTime::now(),
    });
    if decision == Decision::Sleep {
        let now = std::time::Instant::now();
        let armed = match super::armed_macs() {
            Ok(armed) => armed,
            Err(e) => {
                gate.refuse(format!("cannot read the armed MACs: {e:#}"), None, now);
                return Ok(());
            }
        };
        if gate.holds(armed.as_deref(), now) {
            return Ok(());
        }
        let wake = match super::own_wake_target(provider).await {
            Ok(wake) => wake,
            Err(e) => {
                gate.refuse(format!("cannot work out the wake path: {e:#}"), armed, now);
                return Ok(());
            }
        };
        if let Some(reason) = wake.no_wake_path {
            gate.refuse(
                format!("no member could wake this one: {reason}"),
                armed,
                now,
            );
            return Ok(());
        }
        tracing::info!("[power] idle past sleepAfterIdleSecs; going to sleep");
        super::sleep_with_wake_target(provider, wake, false).await?;
        *gate = WakePathGate::default();
    }
    Ok(())
}

/// Announce every sleep, including ones the user or the OS started. The delay
/// inhibitor gives the announcement time to leave before the machine stops; it
/// is released for the sleep and taken again on resume. Returns when the
/// event stream ends.
async fn announce_around_sleep(provider: &dyn PowerProvider) -> Result<()> {
    let mut events = provider.sleep_events().await?;
    let mut delay = delay_inhibitor(provider).await?;
    set_announcer_alive(true);
    while let Some(going) = events.next().await {
        if going {
            super::announce_asleep(provider).await;
            delay = None;
        } else {
            AWAKE_SINCE_UNIX.store(utils::time::now().unix_seconds(), Ordering::Relaxed);
            super::announce(PowerState::Awake, WakeTarget::default()).await;
            delay = delay_inhibitor(provider)
                .await
                .inspect_err(|e| tracing::warn!("[power] no delay inhibitor after resume: {e:#}"))
                .ok()
                .flatten();
        }
    }
    drop(delay);
    Ok(())
}

async fn delay_inhibitor(provider: &dyn PowerProvider) -> Result<Option<Inhibitor>> {
    static DENIAL_REPORTED: AtomicBool = AtomicBool::new(false);
    match provider.inhibit(DELAY_REASON, InhibitMode::Delay).await {
        Ok(inhibitor) => Ok(Some(inhibitor)),
        Err(e) if e.downcast_ref::<InhibitorDenied>().is_some() => {
            if !DENIAL_REPORTED.swap(true, Ordering::Relaxed) {
                tracing::warn!(
                    "[power] announcing sleep without a delay inhibitor; announcements may not \
                     leave before suspend: {e:#}"
                );
            }
            Ok(None)
        }
        Err(e) => Err(e),
    }
}

async fn supervise_announcer(
    provider: Arc<dyn PowerProvider>,
    restart_after: Duration,
    runs: Option<usize>,
) {
    let mut run = 0;
    loop {
        let outcome = announce_around_sleep(provider.as_ref()).await;
        set_announcer_alive(false);
        match outcome {
            Ok(()) => tracing::warn!("[power] sleep events ended; restarting the announcer"),
            Err(e) => tracing::warn!("[power] sleep announcer stopped: {e:#}"),
        }
        crate::power_state::lower_self_fence();
        if crate::power_state::awake_owed() {
            super::announce(PowerState::Awake, WakeTarget::default()).await;
        }
        run += 1;
        if runs.is_some_and(|max| run >= max) {
            return;
        }
        tokio::time::sleep(restart_after).await;
    }
}

pub fn spawn() {
    static SPAWNED: std::sync::OnceLock<()> = std::sync::OnceLock::new();
    if SPAWNED.set(()).is_err() {
        return;
    }
    AWAKE_SINCE_UNIX.store(utils::time::now().unix_seconds(), Ordering::Relaxed);
    let Some(provider) = super::provider::provider() else {
        return;
    };
    tokio::spawn(keep_awake::hold_while_busy(provider.clone()));
    tokio::spawn(supervise_announcer(
        provider.clone(),
        ANNOUNCER_RESTART,
        None,
    ));
    tokio::spawn(super::announce(PowerState::Awake, WakeTarget::default()));
    drop(periodic::spawn(
        PeriodicSpec {
            name: "system.power.idle",
            initial_delay: TICK_INTERVAL,
            interval: TICK_INTERVAL,
        },
        {
            let gate = Arc::new(tokio::sync::Mutex::new(WakePathGate::default()));
            periodic::boxed(move || tick(provider.clone(), Arc::clone(&gate)))
        },
    ));
}

#[cfg(test)]
mod tests {
    use super::*;

    const HOUR: Duration = Duration::from_hours(1);

    fn at(secs: u64) -> SystemTime {
        UNIX_EPOCH + Duration::from_secs(secs)
    }

    fn inputs(work: &[String]) -> Inputs<'_> {
        Inputs {
            sleep_after_idle: Some(Duration::from_mins(30)),
            work,
            user_idle_since: Some(at(1_000_000)),
            orca_active_unix: 0,
            awake_since_unix: 0,
            now: at(1_000_000) + HOUR,
        }
    }

    #[test]
    fn idle_past_the_threshold_sleeps() {
        assert_eq!(decide(&inputs(&[])), Decision::Sleep);
    }

    #[test]
    fn without_the_policy_it_never_sleeps() {
        let i = Inputs {
            sleep_after_idle: None,
            ..inputs(&[])
        };
        assert!(matches!(decide(&i), Decision::Stay(_)));
    }

    #[test]
    fn orca_work_keeps_it_awake() {
        let work = vec!["backup".to_owned()];
        assert_eq!(
            decide(&inputs(&work)),
            Decision::Stay("orca is working: backup".into())
        );
    }

    #[test]
    fn an_active_user_keeps_it_awake() {
        let i = Inputs {
            user_idle_since: None,
            ..inputs(&[])
        };
        assert_eq!(decide(&i), Decision::Stay("someone is using it".into()));
    }

    #[test]
    fn a_fresh_wake_restarts_the_idle_clock() {
        let i = Inputs {
            awake_since_unix: 1_000_000 + 3000,
            ..inputs(&[])
        };
        assert!(matches!(decide(&i), Decision::Stay(_)));
    }

    #[test]
    fn a_recent_peer_call_restarts_the_idle_clock() {
        let i = Inputs {
            orca_active_unix: 1_000_000 + 3000,
            ..inputs(&[])
        };
        assert!(matches!(decide(&i), Decision::Stay(_)));
    }

    use super::super::fake::{FakePower, InhibitAnswer};

    fn with_db<T>(f: impl FnOnce(&tokio::runtime::Runtime) -> T) -> T {
        let dir = tempfile::tempdir().unwrap();
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        db::with_thread_db_path(&dir.path().join("idle.db"), || f(&rt))
    }

    fn idle_for_an_hour() -> FakePower {
        FakePower {
            idle_since: Some(SystemTime::now() - HOUR),
            nics: vec![super::super::provider::NicWol {
                iface: "enp5s0".into(),
                mac: "aa:bb:cc:dd:ee:01".into(),
                enabled: Some("g".into()),
                ..Default::default()
            }],
            ..FakePower::default()
        }
    }

    #[test]
    fn idle_sleep_waits_for_the_announcer() {
        with_db(|rt| {
            let power = idle_for_an_hour();
            let quiet = |announcer_alive| OrcaActivity {
                announcer_alive,
                work: Vec::new(),
                active_unix: 0,
                awake_since_unix: 0,
            };
            let after = Some(Duration::from_mins(1));
            rt.block_on(sleep_if_idle(
                &power,
                after,
                quiet(false),
                &mut WakePathGate::default(),
            ))
            .unwrap();
            assert_eq!(*power.suspended.lock().unwrap(), 0);
            rt.block_on(sleep_if_idle(
                &power,
                after,
                quiet(true),
                &mut WakePathGate::default(),
            ))
            .unwrap();
            assert_eq!(*power.suspended.lock().unwrap(), 1);
        });
    }

    fn unreadable_nic() -> super::super::provider::NicWol {
        super::super::provider::NicWol {
            iface: "enp13s0".into(),
            read_error: Some("Operation not permitted".into()),
            ..Default::default()
        }
    }

    #[test]
    fn idle_sleep_is_refused_without_a_wake_path() {
        for nics in [
            vec![unreadable_nic()],
            vec![],
            vec![super::super::provider::NicWol {
                iface: "enp5s0".into(),
                mac: "aa:bb:cc:dd:ee:01".into(),
                enabled: Some("d".into()),
                ..Default::default()
            }],
        ] {
            with_db(|rt| {
                let power = FakePower {
                    nics,
                    ..idle_for_an_hour()
                };
                let mut gate = WakePathGate::default();
                rt.block_on(sleep_if_idle(&power, AFTER, busy_free(), &mut gate))
                    .unwrap();
                assert!(gate.refusal.is_some());
                assert_eq!(*power.suspended.lock().unwrap(), 0);
                assert!(!crate::power_state::self_fenced());
            });
        }
    }

    const AFTER: Option<Duration> = Some(Duration::from_mins(1));

    fn busy_free() -> OrcaActivity {
        OrcaActivity {
            announcer_alive: true,
            work: Vec::new(),
            active_unix: 0,
            awake_since_unix: 0,
        }
    }

    #[test]
    fn a_standing_refusal_skips_the_nic_read_until_the_recheck() {
        with_db(|rt| {
            let power = FakePower {
                nics: vec![unreadable_nic()],
                ..idle_for_an_hour()
            };
            let mut gate = WakePathGate::default();
            for _ in 0..3 {
                rt.block_on(sleep_if_idle(&power, AFTER, busy_free(), &mut gate))
                    .unwrap();
            }
            assert_eq!(*power.wol_calls.lock().unwrap(), 1);
            gate.recheck_at = Some(std::time::Instant::now());
            rt.block_on(sleep_if_idle(&power, AFTER, busy_free(), &mut gate))
                .unwrap();
            assert_eq!(*power.wol_calls.lock().unwrap(), 2);
            assert_eq!(*power.suspended.lock().unwrap(), 0);
        });
    }

    #[test]
    fn arming_after_a_refusal_lets_the_next_tick_sleep() {
        with_db(|rt| {
            let power = FakePower {
                nics: vec![unreadable_nic()],
                ..idle_for_an_hour()
            };
            let mut gate = WakePathGate::default();
            rt.block_on(sleep_if_idle(&power, AFTER, busy_free(), &mut gate))
                .unwrap();
            assert!(gate.refusal.is_some());
            assert_eq!(*power.suspended.lock().unwrap(), 0);
            super::super::record_armed_macs(&[super::super::provider::ArmReport {
                mac: "aa:bb:cc:dd:ee:05".into(),
                ..Default::default()
            }])
            .unwrap();
            rt.block_on(sleep_if_idle(&power, AFTER, busy_free(), &mut gate))
                .unwrap();
            assert_eq!(*power.suspended.lock().unwrap(), 1);
            assert!(gate.refusal.is_none());
        });
    }

    #[test]
    fn a_new_arm_state_rechecks_at_once() {
        let now = std::time::Instant::now();
        let mut gate = WakePathGate::default();
        gate.refuse("no wired interface".into(), None, now);
        assert!(gate.holds(None, now));
        assert!(!gate.holds(Some(&["aa:bb:cc:dd:ee:01".to_owned()]), now));
        assert!(!gate.holds(None, now + WAKE_PATH_RECHECK));
    }

    #[test]
    fn a_kernel_sleep_is_announced_even_without_a_wake_path() {
        with_db(|rt| {
            let power = FakePower {
                nics: vec![unreadable_nic()],
                ..FakePower::default()
            };
            rt.block_on(super::super::announce_asleep(&power));
            assert!(crate::power_state::self_fenced());
        });
    }

    #[test]
    fn an_ended_event_stream_lowers_the_fence_and_restarts_the_announcer() {
        with_db(|rt| {
            let power = Arc::new(FakePower {
                sleep_events: vec![true],
                ..FakePower::default()
            });
            rt.block_on(supervise_announcer(power.clone(), Duration::ZERO, Some(2)));
            assert_eq!(*power.sleep_event_calls.lock().unwrap(), 2);
            assert!(!crate::power_state::self_fenced());
            assert!(!announcer_alive());
        });
    }

    #[test]
    fn a_denied_inhibitor_leaves_the_announcer_running_without_it() {
        with_db(|rt| {
            let power = FakePower {
                inhibit: InhibitAnswer::Deny,
                sleep_events: vec![true, false],
                ..FakePower::default()
            };
            rt.block_on(announce_around_sleep(&power)).unwrap();
            assert!(power.inhibitors.lock().unwrap().is_empty());
            assert!(!crate::power_state::self_fenced());
        });
    }

    #[test]
    fn a_refused_inhibitor_stops_the_announcer_without_leaving_the_fence_up() {
        with_db(|rt| {
            let power = Arc::new(FakePower {
                inhibit: InhibitAnswer::Refuse,
                ..FakePower::default()
            });
            rt.block_on(crate::power_state::announce(
                PowerState::Asleep,
                WakeTarget::default(),
            ))
            .unwrap();
            assert!(crate::power_state::self_fenced());
            rt.block_on(supervise_announcer(power, Duration::ZERO, Some(1)));
            assert!(!crate::power_state::self_fenced());
            assert!(!crate::power_state::awake_owed());
        });
    }
}
