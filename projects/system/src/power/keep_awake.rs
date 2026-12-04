//! orca keeps a member awake only while it has work there: each piece of work
//! holds a [`KeepAwake`] guard, and while any guard lives one logind block
//! inhibitor names them all, so `systemd-inhibit --list` shows why.

use std::collections::HashMap;
use std::sync::atomic::{AtomicI64, AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use serde::{Deserialize, Serialize};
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

pub const MESH_KEEP_AWAKE_METHOD: &str = "mesh/keep-awake";
/// A lease the holder stops renewing lapses after this, so a crashed caller
/// cannot keep the member awake forever.
pub const LEASE_TTL: Duration = Duration::from_secs(120);
const MAX_LEASES_PER_PEER: usize = 32;
const MAX_WHAT_CHARS: usize = 64;

/// A peer's request to keep this member awake while it works here, renewed
/// before [`LEASE_TTL`] and released when the work ends.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LeaseParams {
    pub lease: String,
    pub what: String,
    #[serde(default)]
    pub release: bool,
}

struct Lease {
    _guard: KeepAwake,
    renewals: u64,
}

type LeaseKey = (String, String);

fn leases() -> &'static Mutex<HashMap<LeaseKey, Lease>> {
    static LEASES: OnceLock<Mutex<HashMap<LeaseKey, Lease>>> = OnceLock::new();
    LEASES.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Take, renew or release a peer's lease. Each take or renewal arms a lapse
/// after [`LEASE_TTL`] that only fires if no later renewal arrived.
pub fn apply_lease(peer_id: &str, params: &LeaseParams) -> anyhow::Result<()> {
    let key = (peer_id.to_string(), params.lease.clone());
    let mut map = leases().lock().unwrap_or_else(|e| e.into_inner());
    if params.release {
        map.remove(&key);
        return Ok(());
    }
    let renewals = match map.get_mut(&key) {
        Some(lease) => {
            lease.renewals += 1;
            lease.renewals
        }
        None => {
            let held = map.keys().filter(|(p, _)| p == peer_id).count();
            anyhow::ensure!(
                held < MAX_LEASES_PER_PEER,
                "{peer_id} already holds {held} keep-awake leases"
            );
            let what: String = params.what.chars().take(MAX_WHAT_CHARS).collect();
            map.insert(
                key.clone(),
                Lease {
                    _guard: keep_awake(format!("{what} for {peer_id}")),
                    renewals: 0,
                },
            );
            0
        }
    };
    drop(map);
    touch();
    tokio::spawn(async move {
        tokio::time::sleep(LEASE_TTL).await;
        let mut map = leases().lock().unwrap_or_else(|e| e.into_inner());
        if map.get(&key).is_some_and(|l| l.renewals == renewals) {
            map.remove(&key);
        }
    });
    Ok(())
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

    fn lease(id: &str, release: bool) -> LeaseParams {
        LeaseParams {
            lease: id.into(),
            what: "model".into(),
            release,
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_lease_keeps_the_member_awake_until_released() {
        let peer = uuid::Uuid::now_v7().to_string();
        let label = format!("model for {peer}");
        apply_lease(&peer, &lease("l1", false)).unwrap();
        assert!(work().contains(&label));
        apply_lease(&peer, &lease("l1", true)).unwrap();
        assert!(!work().contains(&label));
    }

    #[tokio::test(start_paused = true)]
    async fn a_renewed_lease_outlives_its_first_ttl_and_an_abandoned_one_lapses() {
        let peer = uuid::Uuid::now_v7().to_string();
        let label = format!("model for {peer}");
        apply_lease(&peer, &lease("l1", false)).unwrap();
        tokio::time::sleep(LEASE_TTL / 2).await;
        apply_lease(&peer, &lease("l1", false)).unwrap();
        tokio::time::sleep(LEASE_TTL / 2 + Duration::from_secs(1)).await;
        assert!(work().contains(&label));
        tokio::time::sleep(LEASE_TTL).await;
        assert!(!work().contains(&label));
    }

    #[tokio::test(start_paused = true)]
    async fn one_peer_cannot_take_unbounded_leases() {
        let peer = uuid::Uuid::now_v7().to_string();
        for i in 0..MAX_LEASES_PER_PEER {
            apply_lease(&peer, &lease(&i.to_string(), false)).unwrap();
        }
        assert!(apply_lease(&peer, &lease("one more", false)).is_err());
        for i in 0..MAX_LEASES_PER_PEER {
            apply_lease(&peer, &lease(&i.to_string(), true)).unwrap();
        }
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
