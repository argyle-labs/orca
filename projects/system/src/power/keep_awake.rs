//! orca keeps a member awake only while it has work there: each piece of work
//! holds a [`KeepAwake`] guard, and while any guard lives one logind block
//! inhibitor names them all, so `systemd-inhibit --list` shows why.

use std::sync::atomic::{AtomicI64, AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};

use tokio::sync::watch;

use super::provider::{InhibitMode, Inhibitor, PowerProvider};

static WORK: Mutex<Vec<(u64, String)>> = Mutex::new(Vec::new());
static NEXT_ID: AtomicU64 = AtomicU64::new(1);
static LAST_ACTIVITY_UNIX: AtomicI64 = AtomicI64::new(0);

fn changed() -> &'static watch::Sender<u64> {
    static TX: OnceLock<watch::Sender<u64>> = OnceLock::new();
    TX.get_or_init(|| watch::channel(0).0)
}

#[must_use = "the machine may sleep as soon as the guard drops"]
pub struct KeepAwake(u64);

pub fn keep_awake(what: impl Into<String>) -> KeepAwake {
    let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
    WORK.lock()
        .unwrap_or_else(|e| e.into_inner())
        .push((id, what.into()));
    changed().send_modify(|g| *g += 1);
    touch();
    KeepAwake(id)
}

impl Drop for KeepAwake {
    fn drop(&mut self) {
        WORK.lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|(id, _)| *id != self.0);
        changed().send_modify(|g| *g += 1);
        touch();
    }
}

pub fn work() -> Vec<String> {
    WORK.lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .map(|(_, w)| w.clone())
        .collect()
}

/// Brief orca activity, such as a peer's call, that restarts the idle clock
/// without holding an inhibitor.
pub fn touch() {
    LAST_ACTIVITY_UNIX.fetch_max(utils::time::now().unix_seconds(), Ordering::Relaxed);
}

pub fn last_activity_unix() -> i64 {
    LAST_ACTIVITY_UNIX.load(Ordering::Relaxed)
}

pub fn subscribe() -> watch::Receiver<u64> {
    changed().subscribe()
}

pub fn inhibitor_reason(work: &[String]) -> Option<String> {
    (!work.is_empty()).then(|| format!("orca: {}", work.join(", ")))
}

pub struct Held {
    reason: String,
    _inhibitor: Inhibitor,
}

/// Bring the held inhibitor in line with the current work. A new one is taken
/// before the old one drops, so the machine is never briefly free to sleep.
pub async fn reconcile(
    provider: &dyn PowerProvider,
    held: Option<Held>,
    work: &[String],
) -> Option<Held> {
    let reason = inhibitor_reason(work)?;
    if held.as_ref().is_some_and(|h| h.reason == reason) {
        return held;
    }
    match provider.inhibit(&reason, InhibitMode::Block).await {
        Ok(inhibitor) => Some(Held {
            reason,
            _inhibitor: inhibitor,
        }),
        Err(e) => {
            tracing::warn!("[power] cannot hold sleep off for {reason}: {e:#}");
            held
        }
    }
}

pub async fn hold_while_busy(provider: std::sync::Arc<dyn PowerProvider>) {
    let mut rx = subscribe();
    let mut held = None;
    loop {
        held = reconcile(provider.as_ref(), held, &work()).await;
        if rx.changed().await.is_err() {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::fake::FakePower;
    use super::*;

    #[tokio::test]
    async fn the_inhibitor_follows_the_work_and_names_it() {
        let power = FakePower::default();
        let held = reconcile(&power, None, &["backup".into()]).await;
        assert_eq!(*power.inhibitors.lock().unwrap(), ["orca: backup"]);
        let held = reconcile(&power, held, &["backup".into(), "ci build".into()]).await;
        assert_eq!(
            *power.inhibitors.lock().unwrap(),
            ["orca: backup, ci build"]
        );
        let held = reconcile(&power, held, &[]).await;
        assert!(held.is_none());
        assert!(power.inhibitors.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn unchanged_work_keeps_the_same_inhibitor() {
        let power = FakePower::default();
        let held = reconcile(&power, None, &["backup".into()]).await;
        let _held = reconcile(&power, held, &["backup".into()]).await;
        assert_eq!(power.inhibitors.lock().unwrap().len(), 1);
    }

    #[test]
    fn a_guard_lists_its_work_until_dropped() {
        let label = format!("test work {}", uuid::Uuid::now_v7());
        let guard = keep_awake(label.clone());
        assert!(work().contains(&label));
        assert!(last_activity_unix() > 0);
        drop(guard);
        assert!(!work().contains(&label));
    }
}
