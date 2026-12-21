//! orca keeps a member awake only while it has work there: each piece of work
//! holds a [`KeepAwake`] guard, and while any guard lives one logind block
//! inhibitor names them all, so `systemd-inhibit --list` shows why.

use std::collections::HashMap;
use std::sync::atomic::{AtomicI64, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use tokio::time::Instant;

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
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .push((id, what.into()));
    changed().send_modify(|g| *g += 1);
    touch();
    KeepAwake(id)
}

impl Drop for KeepAwake {
    fn drop(&mut self) {
        WORK.lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .retain(|(id, _)| *id != self.0);
        changed().send_modify(|g| *g += 1);
        touch();
    }
}

pub fn work() -> Vec<String> {
    WORK.lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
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

#[must_use]
pub fn subscribe() -> watch::Receiver<u64> {
    changed().subscribe()
}

#[must_use]
pub fn inhibitor_reason(work: &[String]) -> Option<String> {
    (!work.is_empty()).then(|| format!("orca: {}", work.join(", ")))
}

pub const MESH_KEEP_AWAKE_METHOD: &str = "mesh/keep-awake";
/// A lease the holder stops renewing lapses after this, so a crashed caller
/// cannot keep the member awake forever.
pub const LEASE_TTL: Duration = Duration::from_mins(2);
/// A peer keeps this member awake for one kind of work at most this long in a
/// stretch, however many leases it takes in turn.
pub const LEASE_MAX_LIFETIME: Duration = Duration::from_hours(6);
/// After the cap, or once a peer holds nothing for this long, its stretch for
/// that work starts over. A cooldown rather than a rolling window: a window
/// would let a peer resume the moment its oldest hour slid out, keeping the
/// member awake almost without a break.
pub const LEASE_COOLDOWN: Duration = Duration::from_mins(30);
const MAX_LEASES_PER_PEER: usize = 32;
pub const MAX_LEASE_ID_LEN: usize = 64;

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

struct WakeLease {
    _guard: KeepAwake,
    what: String,
    lapses: Instant,
}

struct Stretch {
    began: Instant,
    last_held: Instant,
    capped: Option<Instant>,
}

type LeaseKey = (String, String);

#[derive(Default)]
struct Leases {
    held: HashMap<LeaseKey, WakeLease>,
    stretches: HashMap<LeaseKey, Stretch>,
    sweeper: Option<tokio::task::JoinHandle<()>>,
}

#[derive(Clone, Default)]
struct LeaseTable(Arc<Mutex<Leases>>);

fn leases() -> &'static LeaseTable {
    static LEASES: OnceLock<LeaseTable> = OnceLock::new();
    LEASES.get_or_init(LeaseTable::default)
}

/// Take, renew or release a peer's lease. Only work this member's own
/// `wakeFor` policy names can hold it awake.
pub fn apply_lease(peer_id: &str, params: &LeaseParams, wake_for: &[String]) -> anyhow::Result<()> {
    leases().apply(peer_id, params, wake_for)
}

impl LeaseTable {
    fn apply(
        &self,
        peer_id: &str,
        params: &LeaseParams,
        wake_for: &[String],
    ) -> anyhow::Result<()> {
        anyhow::ensure!(
            params.lease.len() <= MAX_LEASE_ID_LEN,
            "a keep-awake lease id is at most {MAX_LEASE_ID_LEN} bytes"
        );
        let key = (peer_id.to_owned(), params.lease.clone());
        let mut table = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if params.release {
            table.held.remove(&key);
            return Ok(());
        }
        anyhow::ensure!(
            super::policy::WAKE_ACTIONS.contains(&params.what.as_str())
                && wake_for.contains(&params.what),
            "this system is not kept awake for `{}` work",
            params.what
        );
        let now = Instant::now();
        table
            .stretches
            .retain(|_, s| now.duration_since(s.capped.unwrap_or(s.last_held)) < LEASE_COOLDOWN);
        let budget = (peer_id.to_owned(), params.what.clone());
        let stretch = table.stretches.entry(budget).or_insert(Stretch {
            began: now,
            last_held: now,
            capped: None,
        });
        if stretch.capped.is_none() && now.duration_since(stretch.began) >= LEASE_MAX_LIFETIME {
            stretch.capped = Some(now);
        }
        if stretch.capped.is_some() {
            table
                .held
                .retain(|(p, _), l| !(p == peer_id && l.what == params.what));
            anyhow::bail!(
                "{peer_id} kept this system awake for `{}` work for its maximum stretch; it may again after a cooldown",
                params.what
            );
        }
        stretch.last_held = now;
        if let Some(lease) = table.held.get_mut(&key) {
            lease.lapses = now + LEASE_TTL;
        } else {
            let held = table.held.keys().filter(|(p, _)| p == peer_id).count();
            anyhow::ensure!(
                held < MAX_LEASES_PER_PEER,
                "{peer_id} already holds {held} keep-awake leases"
            );
            table.held.insert(
                key,
                WakeLease {
                    _guard: keep_awake(format!("{} for {peer_id}", params.what)),
                    what: params.what.clone(),
                    lapses: now + LEASE_TTL,
                },
            );
        }
        if table
            .sweeper
            .as_ref()
            .is_none_or(tokio::task::JoinHandle::is_finished)
        {
            table.sweeper = Some(tokio::spawn(sweep_lapsed_leases(self.clone())));
        }
        drop(table);
        touch();
        Ok(())
    }
}

/// One task per member drops leases past their deadline and exits once none
/// are held.
async fn sweep_lapsed_leases(leases: LeaseTable) {
    loop {
        let next = {
            let mut table = leases
                .0
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let now = Instant::now();
            table.held.retain(|_, l| l.lapses > now);
            let next = table.held.values().map(|l| l.lapses).min();
            if next.is_none() {
                table.sweeper = None;
            }
            drop(table);
            match next {
                Some(next) => next,
                None => return,
            }
        };
        tokio::time::sleep_until(next).await;
    }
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

pub async fn hold_while_busy(provider: Arc<dyn PowerProvider>) {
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

    fn model() -> Vec<String> {
        vec!["model".into()]
    }

    #[tokio::test(start_paused = true)]
    async fn a_lease_keeps_the_member_awake_until_released() {
        let peer = uuid::Uuid::now_v7().to_string();
        let table = LeaseTable::default();
        let label = format!("model for {peer}");
        table.apply(&peer, &lease("l1", false), &model()).unwrap();
        assert!(work().contains(&label));
        table.apply(&peer, &lease("l1", true), &model()).unwrap();
        assert!(!work().contains(&label));
    }

    #[tokio::test(start_paused = true)]
    async fn a_member_that_did_not_opt_in_refuses_the_lease() {
        let peer = uuid::Uuid::now_v7().to_string();
        let table = LeaseTable::default();
        assert!(table.apply(&peer, &lease("l1", false), &[]).is_err());
        let unknown = LeaseParams {
            what: "evil\nreason".into(),
            ..lease("l2", false)
        };
        assert!(
            table
                .apply(&peer, &unknown, &["evil\nreason".into()])
                .is_err()
        );
        assert!(!work().iter().any(|w| w.contains(&peer)));
    }

    #[tokio::test(start_paused = true)]
    async fn a_renewed_lease_outlives_its_first_ttl_and_an_abandoned_one_lapses() {
        let peer = uuid::Uuid::now_v7().to_string();
        let table = LeaseTable::default();
        let label = format!("model for {peer}");
        table.apply(&peer, &lease("l1", false), &model()).unwrap();
        tokio::time::sleep(LEASE_TTL / 2).await;
        table.apply(&peer, &lease("l1", false), &model()).unwrap();
        tokio::time::sleep(LEASE_TTL / 2 + Duration::from_secs(1)).await;
        assert!(work().contains(&label));
        tokio::time::sleep(LEASE_TTL).await;
        assert!(!work().contains(&label));
    }

    #[tokio::test(start_paused = true)]
    async fn no_lease_outlives_its_maximum_lifetime() {
        let peer = uuid::Uuid::now_v7().to_string();
        let table = LeaseTable::default();
        let label = format!("model for {peer}");
        table.apply(&peer, &lease("l1", false), &model()).unwrap();
        let mut renewed = Duration::ZERO;
        while renewed < LEASE_MAX_LIFETIME {
            tokio::time::sleep(LEASE_TTL / 3).await;
            renewed += LEASE_TTL / 3;
            if table.apply(&peer, &lease("l1", false), &model()).is_err() {
                break;
            }
        }
        assert!(renewed >= LEASE_MAX_LIFETIME);
        assert!(!work().contains(&label));
    }

    #[test]
    fn renewals_never_add_tasks() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .start_paused(true)
            .build()
            .unwrap();
        rt.block_on(async {
            let peer = uuid::Uuid::now_v7().to_string();
            let table = LeaseTable::default();
            table.apply(&peer, &lease("l1", false), &model()).unwrap();
            let tasks = tokio::runtime::Handle::current()
                .metrics()
                .num_alive_tasks();
            for _ in 0..50 {
                table.apply(&peer, &lease("l1", false), &model()).unwrap();
            }
            assert_eq!(
                tokio::runtime::Handle::current()
                    .metrics()
                    .num_alive_tasks(),
                tasks
            );
            table.apply(&peer, &lease("l1", true), &model()).unwrap();
        });
    }

    #[tokio::test(start_paused = true)]
    async fn fresh_lease_ids_do_not_reset_the_maximum_lifetime() {
        let peer = uuid::Uuid::now_v7().to_string();
        let table = LeaseTable::default();
        let label = format!("model for {peer}");
        let mut elapsed = Duration::ZERO;
        let mut n = 0;
        while elapsed < LEASE_MAX_LIFETIME {
            table
                .apply(&peer, &lease(&n.to_string(), false), &model())
                .unwrap();
            table
                .apply(&peer, &lease(&n.to_string(), true), &model())
                .unwrap();
            n += 1;
            tokio::time::sleep(LEASE_TTL / 3).await;
            elapsed += LEASE_TTL / 3;
        }
        assert!(
            table
                .apply(&peer, &lease("fresh", false), &model())
                .is_err()
        );
        assert!(!work().contains(&label));
        tokio::time::sleep(LEASE_COOLDOWN.checked_sub(Duration::from_secs(1)).unwrap()).await;
        assert!(
            table
                .apply(&peer, &lease("fresh", false), &model())
                .is_err()
        );
        tokio::time::sleep(Duration::from_secs(1)).await;
        table
            .apply(&peer, &lease("fresh", false), &model())
            .unwrap();
        assert!(work().contains(&label));
        table.apply(&peer, &lease("fresh", true), &model()).unwrap();
    }

    #[tokio::test(start_paused = true)]
    async fn a_peer_idle_past_the_cooldown_starts_a_new_stretch() {
        let peer = uuid::Uuid::now_v7().to_string();
        let table = LeaseTable::default();
        table.apply(&peer, &lease("a", false), &model()).unwrap();
        table.apply(&peer, &lease("a", true), &model()).unwrap();
        tokio::time::sleep(LEASE_MAX_LIFETIME).await;
        table.apply(&peer, &lease("b", false), &model()).unwrap();
        table.apply(&peer, &lease("b", true), &model()).unwrap();
    }

    #[tokio::test(start_paused = true)]
    async fn a_lease_id_longer_than_the_cap_is_refused() {
        let peer = uuid::Uuid::now_v7().to_string();
        let table = LeaseTable::default();
        let at_cap = "x".repeat(MAX_LEASE_ID_LEN);
        table
            .apply(&peer, &lease(&at_cap, false), &model())
            .unwrap();
        table.apply(&peer, &lease(&at_cap, true), &model()).unwrap();
        let over = "x".repeat(MAX_LEASE_ID_LEN + 1);
        assert!(table.apply(&peer, &lease(&over, false), &model()).is_err());
        assert!(!work().iter().any(|w| w.contains(&peer)));
    }

    #[tokio::test(start_paused = true)]
    async fn one_peer_cannot_take_unbounded_leases() {
        let peer = uuid::Uuid::now_v7().to_string();
        let table = LeaseTable::default();
        for i in 0..MAX_LEASES_PER_PEER {
            table
                .apply(&peer, &lease(&i.to_string(), false), &model())
                .unwrap();
        }
        assert!(
            table
                .apply(&peer, &lease("one more", false), &model())
                .is_err()
        );
        for i in 0..MAX_LEASES_PER_PEER {
            table
                .apply(&peer, &lease(&i.to_string(), true), &model())
                .unwrap();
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
