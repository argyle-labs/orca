//! Automatic sleep, for members whose policy opts in with
//! `sleepAfterIdleSecs`, and the announcements around every sleep however it
//! was started.

use std::sync::Arc;
use std::sync::atomic::{AtomicI64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::Result;
use futures::StreamExt;

use super::keep_awake;
use super::provider::{InhibitMode, PowerProvider};
use crate::mesh::power_state::{PowerState, WakeTarget};
use crate::periodic::{self, PeriodicSpec};

const TICK_INTERVAL: Duration = Duration::from_secs(60);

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

async fn tick(provider: Arc<dyn PowerProvider>) -> Result<()> {
    let sleep_after_idle = super::policy::resolve()?.config.sleep_after_idle();
    if sleep_after_idle.is_none() {
        return Ok(());
    }
    let work = keep_awake::work();
    let decision = decide(&Inputs {
        sleep_after_idle,
        work: &work,
        user_idle_since: provider.idle_since().await?,
        orca_active_unix: keep_awake::last_activity_unix(),
        awake_since_unix: AWAKE_SINCE_UNIX.load(Ordering::Relaxed),
        now: SystemTime::now(),
    });
    if decision == Decision::Sleep {
        tracing::info!("[power] idle past sleepAfterIdleSecs; going to sleep");
        super::go_to_sleep(provider.as_ref()).await?;
    }
    Ok(())
}

/// Announce every sleep, including ones the user or the OS started. The delay
/// inhibitor gives the announcement time to leave before the machine stops.
async fn announce_around_sleep(provider: Arc<dyn PowerProvider>) -> Result<()> {
    let mut events = provider.sleep_events().await?;
    let mut delay = provider
        .inhibit("orca: tell the mesh", InhibitMode::Delay)
        .await?;
    while let Some(going) = events.next().await {
        if going {
            super::announce_asleep(provider.as_ref()).await;
            drop(delay);
            delay = provider
                .inhibit("orca: tell the mesh", InhibitMode::Delay)
                .await?;
        } else {
            AWAKE_SINCE_UNIX.store(utils::time::now().unix_seconds(), Ordering::Relaxed);
            super::announce(PowerState::Awake, WakeTarget::default()).await;
        }
    }
    Ok(())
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
    let announcer = provider.clone();
    tokio::spawn(async move {
        if let Err(e) = announce_around_sleep(announcer).await {
            tracing::warn!("[power] not announcing sleep to the mesh: {e:#}");
        }
    });
    tokio::spawn(super::announce(PowerState::Awake, WakeTarget::default()));
    std::mem::drop(periodic::spawn(
        PeriodicSpec {
            name: "system.power.idle",
            initial_delay: TICK_INTERVAL,
            interval: TICK_INTERVAL,
        },
        periodic::boxed(move || tick(provider.clone())),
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
}
