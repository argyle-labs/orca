//! Automatic sleep, for members whose policy opts in with
//! `sleepAfterIdleSecs`, and the announcements around every sleep however it
//! was started.

use std::sync::Arc;
#[cfg(not(test))]
use std::sync::atomic::AtomicBool;
use std::sync::atomic::{AtomicI64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::Result;
use futures::StreamExt;

use super::keep_awake;
use super::lifecycle;
use super::provider::{InhibitMode, PowerEvent, PowerProvider};
use crate::mesh::power_state::{PowerState, WakeTarget};
use crate::periodic::{self, PeriodicSpec};

const TICK_INTERVAL: Duration = Duration::from_secs(60);
const LIFECYCLE_INTERVAL: Duration = Duration::from_secs(30);
const ANNOUNCER_RESTART: Duration = Duration::from_secs(5);
const DELAY_REASON: &str = "orca: tell the mesh";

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

async fn tick(provider: Arc<dyn PowerProvider>) -> Result<()> {
    let sleep_after_idle = super::policy::resolve()?.config.sleep_after_idle();
    sleep_if_idle(provider.as_ref(), sleep_after_idle, orca_activity()).await
}

async fn sleep_if_idle(
    provider: &dyn PowerProvider,
    sleep_after_idle: Option<Duration>,
    orca: OrcaActivity,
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
        tracing::info!("[power] idle past sleepAfterIdleSecs; going to sleep");
        super::go_to_sleep(provider).await?;
    }
    Ok(())
}

/// Record and announce every sleep and shutdown, including ones the user or
/// the OS started. The delay inhibitor gives the announcement time to leave
/// before the machine stops; it is released for the transition and taken
/// again on resume or a cancelled shutdown. Returns when the event stream ends.
async fn announce_around_sleep(provider: &dyn PowerProvider) -> Result<()> {
    let mut events = provider.power_events().await?;
    let mut delay = Some(provider.inhibit(DELAY_REASON, InhibitMode::Delay).await?);
    set_announcer_alive(true);
    while let Some(event) = events.next().await {
        let now = utils::time::now().unix_seconds();
        lifecycle::set(lifecycle::after_event(event), now);
        match event {
            PowerEvent::Sleep(true) => {
                super::announce_asleep(provider).await;
                delay = None;
            }
            PowerEvent::Shutdown(true) => {
                super::announce(PowerState::Awake, WakeTarget::default()).await;
                delay = None;
            }
            PowerEvent::Sleep(false) | PowerEvent::Shutdown(false) => {
                AWAKE_SINCE_UNIX.store(now, Ordering::Relaxed);
                super::announce(PowerState::Awake, WakeTarget::default()).await;
                delay = provider
                    .inhibit(DELAY_REASON, InhibitMode::Delay)
                    .await
                    .inspect_err(|e| {
                        tracing::warn!("[power] no delay inhibitor after resume: {e:#}")
                    })
                    .ok();
            }
        }
    }
    drop(delay);
    Ok(())
}

/// Scheduled shutdowns and their blockers change without a signal, so they
/// are read; a change is announced.
async fn refresh_lifecycle(provider: &dyn PowerProvider, now: i64) -> Result<bool> {
    let view = provider.shutdown_view().await?;
    let changed = lifecycle::set(lifecycle::from_view(&view), now).is_some();
    if changed {
        super::announce(PowerState::Awake, WakeTarget::default()).await;
    }
    Ok(changed)
}

/// Keeps the announcer running. Whenever it stops, this member cannot be
/// asleep any more as far as anyone should know: the fence comes down and the
/// mesh hears `awake` before the announcer starts again.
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
        crate::mesh::power_state::lower_self_fence();
        super::announce(PowerState::Awake, WakeTarget::default()).await;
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
    std::mem::drop(periodic::spawn(
        PeriodicSpec {
            name: "system.power.idle",
            initial_delay: TICK_INTERVAL,
            interval: TICK_INTERVAL,
        },
        periodic::boxed({
            let provider = provider.clone();
            move || tick(provider.clone())
        }),
    ));
    std::mem::drop(periodic::spawn(
        PeriodicSpec {
            name: "system.power.lifecycle",
            initial_delay: Duration::ZERO,
            interval: LIFECYCLE_INTERVAL,
        },
        periodic::boxed(move || {
            let provider = provider.clone();
            async move {
                refresh_lifecycle(provider.as_ref(), utils::time::now().unix_seconds()).await?;
                Ok(())
            }
        }),
    ));
}

#[cfg(test)]
mod tests {
    use super::*;

    const HOUR: Duration = Duration::from_secs(3600);

    fn at(secs: u64) -> SystemTime {
        UNIX_EPOCH + Duration::from_secs(secs)
    }

    fn inputs(work: &[String]) -> Inputs<'_> {
        Inputs {
            sleep_after_idle: Some(Duration::from_secs(1800)),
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
        let work = vec!["backup".to_string()];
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

    use super::super::fake::FakePower;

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
            let after = Some(Duration::from_secs(60));
            rt.block_on(sleep_if_idle(&power, after, quiet(false)))
                .unwrap();
            assert_eq!(*power.suspended.lock().unwrap(), 0);
            rt.block_on(sleep_if_idle(&power, after, quiet(true)))
                .unwrap();
            assert_eq!(*power.suspended.lock().unwrap(), 1);
        });
    }

    #[test]
    fn an_ended_event_stream_lowers_the_fence_and_restarts_the_announcer() {
        with_db(|rt| {
            let power = Arc::new(FakePower {
                events: vec![PowerEvent::Sleep(true)],
                ..FakePower::default()
            });
            rt.block_on(supervise_announcer(power.clone(), Duration::ZERO, Some(2)));
            assert_eq!(*power.event_calls.lock().unwrap(), 2);
            assert!(!crate::mesh::power_state::self_fenced());
            assert!(!announcer_alive());
        });
    }

    #[test]
    fn a_shutdown_signal_is_recorded_before_the_delay_is_released() {
        with_db(|rt| {
            let power = Arc::new(FakePower {
                events: vec![PowerEvent::Shutdown(true)],
                ..FakePower::default()
            });
            rt.block_on(announce_around_sleep(power.as_ref())).unwrap();
            assert_eq!(
                lifecycle::current(0).state,
                lifecycle::Lifecycle::ShuttingDown
            );
            assert_eq!(
                *power.delay_released_in.lock().unwrap(),
                [lifecycle::Lifecycle::ShuttingDown]
            );
        });
    }

    #[test]
    fn a_held_off_scheduled_shutdown_is_reported_as_blocked_by_its_holder() {
        with_db(|rt| {
            let power = FakePower {
                view: crate::power::provider::ShutdownView {
                    scheduled_at: Some(1_700_000_000),
                    blockers: vec![("gdm".into(), "user session".into())],
                    ..Default::default()
                },
                ..FakePower::default()
            };
            assert!(rt.block_on(refresh_lifecycle(&power, 10)).unwrap());
            assert!(!rt.block_on(refresh_lifecycle(&power, 20)).unwrap());
            let now = lifecycle::current(0);
            assert_eq!(now.since, 10);
            assert!(now.describe().contains("gdm (user session)"));
        });
    }

    #[test]
    fn a_refused_inhibitor_stops_the_announcer_without_leaving_the_fence_up() {
        with_db(|rt| {
            let power = Arc::new(FakePower {
                refuse_inhibit: true,
                ..FakePower::default()
            });
            rt.block_on(crate::mesh::power_state::announce(
                PowerState::Asleep,
                WakeTarget::default(),
            ))
            .unwrap();
            assert!(crate::mesh::power_state::self_fenced());
            rt.block_on(supervise_announcer(power, Duration::ZERO, Some(1)));
            assert!(!crate::mesh::power_state::self_fenced());
        });
    }
}
