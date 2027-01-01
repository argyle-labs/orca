// The replication bundle is intentionally heterogeneous JSON: each registered
// entity has its own typed row schema, and the engine treats the per-entity
// rows opaquely (typing happens inside the derive-generated merge fn). Mirrors
// db::replicate::merge_bundle and replicate_wire::ReplicateBundle in mesh.
#![allow(clippy::disallowed_types)]

use std::collections::BTreeMap;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use anyhow::Result;
use async_trait::async_trait;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tracing::{debug, info, warn};

/// Address book entry for replication. Transport-agnostic — the engine never
/// cares whether `addr` is `host:port`, a peer_id, or something else; that's
/// the transport's contract.
#[derive(Debug, Clone)]
pub struct TransportPeer {
    pub peer_id: String,
    pub hostname: String,
    pub addr: String,
    /// `None` means the engine will skip this peer (no way to authenticate).
    pub pinned_fp: Option<String>,
}

/// Transport contract that the mesh crate (or any future transport) implements
/// and registers with the engine via [`register`]. Push and fetch return
/// already-verified entity bundles — the transport hides signing.
#[async_trait]
pub trait ReplicationTransport: Send + Sync + 'static {
    /// All paired non-departed peers (excluding self).
    async fn list_peers(&self) -> Result<Vec<TransportPeer>>;
    /// Push our local bundle to a peer; returns rows merged remotely. The
    /// transport signs internally before sending.
    async fn push(&self, peer: &TransportPeer, bundle: &BTreeMap<String, Value>) -> Result<usize>;
    /// Fetch and verify a peer's bundle. Engine just merges the result.
    async fn fetch(&self, peer: &TransportPeer) -> Result<BTreeMap<String, Value>>;
    /// Fetch a peer's per-entity content roots (cheap divergence check).
    /// Returns `entity_name -> hex sha256 of canonical row serialization`.
    async fn fetch_roots(&self, peer: &TransportPeer) -> Result<BTreeMap<String, String>>;
}

static TRANSPORT: OnceLock<Arc<dyn ReplicationTransport>> = OnceLock::new();

/// Install the transport. Called once at daemon boot, before [`spawn`]. Late
/// callers are ignored (returns Err) — the first registration wins so tests
/// can't accidentally clobber a real transport.
pub fn register(transport: Arc<dyn ReplicationTransport>) -> Result<()> {
    TRANSPORT
        .set(transport)
        .map_err(|_| anyhow::anyhow!("replication transport already registered"))
}

fn transport() -> Option<Arc<dyn ReplicationTransport>> {
    TRANSPORT.get().cloned()
}

#[derive::camel_aliases]
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[schemars(
    description = "Per-peer outcome of a single sync (push or pull). `orca system mesh update --action sync` returns these directly so operators see exactly what happened."
)]
pub struct PeerSyncReport {
    pub peer_id: String,
    pub hostname: String,
    #[schemars(description = "`in_sync` (0 merged), `merged` (n>0), `skipped`, `error`.")]
    pub status: String,
    pub merged: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub skip_reason: Option<String>,
    pub duration_ms: u64,
}

const PULL_INTERVAL: Duration = Duration::from_secs(30);
const INITIAL_DELAY: Duration = Duration::from_secs(3);
const PUSH_COALESCE_WINDOW: Duration = Duration::from_millis(50);

/// Divergence backoff bounds (poison-row storms). Arms when a peer we *can* reach
/// keeps failing to converge after a fetch+merge (a poison row — a UNIQUE clash,
/// a key mismatch — keeps an entity's root mismatched), so we don't re-fetch its
/// whole bundle every tick. Reachability (connect/transport failure) is a
/// separate concern — the shared `utils::reachability` gate in [`sync_now`].
const STUCK_BACKOFF_BASE: Duration = Duration::from_secs(30);
const STUCK_BACKOFF_MAX: Duration = Duration::from_mins(10);

#[derive(Clone, Copy)]
struct BackoffState {
    /// Skip pulling from this peer until this instant.
    until: Instant,
    /// Consecutive failed attempts (drives exponential growth).
    streak: u32,
}

fn peer_backoff() -> &'static std::sync::Mutex<std::collections::HashMap<String, BackoffState>> {
    static BACKOFF: OnceLock<std::sync::Mutex<std::collections::HashMap<String, BackoffState>>> =
        OnceLock::new();
    BACKOFF.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
}

/// Clear a peer's divergence backoff — it converged, so resume normal cadence.
fn clear_backoff(peer_id: &str) {
    peer_backoff().lock().unwrap().remove(peer_id);
}

/// Record a failed convergence attempt and return `(delay applied,
/// is_first_failure)`. The `is_first_failure` flag lets the caller log the state
/// transition once (warn) and stay quiet (debug) for the repeats, instead of one
/// warn per tick.
fn bump_backoff(peer_id: &str, now: Instant) -> (Duration, bool) {
    let mut map = peer_backoff().lock().unwrap();
    let entry = map.entry(peer_id.to_owned()).or_insert(BackoffState {
        until: now,
        streak: 0,
    });
    let first = entry.streak == 0;
    entry.streak = entry.streak.saturating_add(1);
    let delay = STUCK_BACKOFF_BASE
        .saturating_mul(1u32 << entry.streak.min(5))
        .min(STUCK_BACKOFF_MAX);
    entry.until = now + delay;
    drop(map);
    (delay, first)
}

/// Remaining divergence backoff for a peer, if a window is still in effect.
fn backoff_remaining(peer_id: &str, now: Instant) -> Option<Duration> {
    let map = peer_backoff().lock().unwrap();
    map.get(peer_id)
        .filter(|s| s.until > now)
        .map(|s| s.until - now)
}

/// Spawn background tasks: push-on-write listener, periodic pull tick, and a
/// one-shot boot push (anti-entropy — peer state propagates as soon as we
/// come back online). No-op if no transport is registered.
pub fn spawn() -> Option<(
    tokio::task::JoinHandle<()>,
    tokio::task::JoinHandle<()>,
    tokio::task::JoinHandle<()>,
)> {
    let _t = transport()?;
    let pull = tokio::spawn(pull_loop());
    let push = tokio::spawn(push_loop());
    let boot = tokio::spawn(boot_anti_entropy());
    info!(
        "[replicate] engine armed — push-on-write + {}s pull backstop + boot anti-entropy",
        PULL_INTERVAL.as_secs()
    );
    Some((pull, push, boot))
}

/// Send our current state to every paired peer once at boot. Covers the
/// "this host was offline and now it's back" case — peers learn our latest
/// rows without waiting for the next origin write.
async fn boot_anti_entropy() {
    let shutdown = utils::shutdown::token();
    tokio::select! {
        () = tokio::time::sleep(INITIAL_DELAY) => {}
        () = shutdown.cancelled() => return,
    }
    if let Err(e) = push_now().await {
        warn!("[replicate.boot] anti-entropy push failed: {e:#}");
    } else {
        debug!("[replicate.boot] anti-entropy push complete");
    }
}

async fn pull_loop() {
    let shutdown = utils::shutdown::token();
    tokio::select! {
        () = tokio::time::sleep(INITIAL_DELAY) => {}
        () = shutdown.cancelled() => return,
    }
    let mut ticker = tokio::time::interval(PULL_INTERVAL);
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        tokio::select! {
            _ = ticker.tick() => {}
            () = shutdown.cancelled() => return,
        }
        match sync_now(None).await {
            Ok(reports) => {
                for r in reports {
                    match r.status.as_str() {
                        "merged" => info!(
                            "[replicate.pull] merged {} row(s) from {}",
                            r.merged, r.hostname
                        ),
                        "error" => warn!(
                            "[replicate.pull] fetch from {} failed: {}",
                            r.hostname,
                            r.error.as_deref().unwrap_or("")
                        ),
                        _ => {}
                    }
                }
            }
            Err(e) => warn!("[replicate.pull] tick aborted: {e:#}"),
        }
    }
}

async fn push_loop() {
    let mut rx = crate::replicate::subscribe();
    let shutdown = utils::shutdown::token();
    loop {
        let recv = tokio::select! {
            r = rx.recv() => r,
            () = shutdown.cancelled() => return,
        };
        match recv {
            Ok(_entity) => {
                tokio::select! {
                    () = tokio::time::sleep(PUSH_COALESCE_WINDOW) => {}
                    () = shutdown.cancelled() => return,
                }
                while rx.try_recv().is_ok() {}
                if let Err(e) = push_now().await {
                    warn!("[replicate.push] push failed: {e:#}");
                }
            }
            Err(tokio::sync::broadcast::error::RecvError::Lagged(n)) => {
                warn!("[replicate.push] lagged {n} notifications — forcing one push");
                if let Err(e) = push_now().await {
                    warn!("[replicate.push] catch-up push failed: {e:#}");
                }
            }
            Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
        }
    }
}

pub async fn sync_now(peer_filter: Option<&str>) -> Result<Vec<PeerSyncReport>> {
    let Some(t) = transport() else {
        anyhow::bail!("no replication transport registered — pair this host first");
    };
    let peers = t.list_peers().await?;
    let mut reports = Vec::with_capacity(peers.len());
    // An explicit `orca system mesh update --action sync --peer <peer>` is a force-refresh: bypass backoff so an
    // operator can always poke a stuck peer on demand.
    let forced = peer_filter.is_some();
    for p in peers {
        if let Some(f) = peer_filter
            && p.hostname != f
            && p.peer_id != f
            && p.addr != f
        {
            continue;
        }
        let started = Instant::now();
        let elapsed = || started.elapsed().as_millis() as u64;
        if p.pinned_fp.is_none() {
            reports.push(PeerSyncReport {
                peer_id: p.peer_id,
                hostname: p.hostname,
                status: "skipped".into(),
                merged: 0,
                error: None,
                skip_reason: Some("no pinned bootstrap pubkey_fp".into()),
                duration_ms: elapsed(),
            });
            continue;
        }
        // Reachability gate (shared source of truth). A peer that's unreachable,
        // backed off, or dormant is skipped on the fast path — this is the single
        // authority the liveness refresher and roster-sync also honour, so a dead
        // peer is dialed at most once per its shared backoff window instead of
        // every 30s tick. Force-refresh (`orca system mesh update --action sync --peer <peer>`) ignores it.
        if !forced && !utils::reachability::should_dial(&p.peer_id, started) {
            let retry = utils::reachability::reachability(&p.peer_id).map_or("unreachable", |s| {
                if s.dormant() {
                    "dormant"
                } else {
                    "unreachable"
                }
            });
            reports.push(PeerSyncReport {
                peer_id: p.peer_id,
                hostname: p.hostname,
                status: "skipped".into(),
                merged: 0,
                error: None,
                skip_reason: Some(format!("{retry} (reachability backoff)")),
                duration_ms: elapsed(),
            });
            continue;
        }
        // Divergence gate (local, reachability-independent): a peer we CAN reach
        // but keep failing to converge with is backed off so a poison row can't
        // drive whole-bundle fetches every tick. Force-refresh ignores it.
        if !forced && let Some(rem) = backoff_remaining(&p.peer_id, started) {
            reports.push(PeerSyncReport {
                peer_id: p.peer_id,
                hostname: p.hostname,
                status: "skipped".into(),
                merged: 0,
                error: None,
                skip_reason: Some(format!("diverging, retry in {}s", rem.as_secs())),
                duration_ms: elapsed(),
            });
            continue;
        }
        let remote_roots = match t.fetch_roots(&p).await {
            Ok(r) => r,
            Err(e) => {
                // Can't reach the peer. For an operator force-refresh, surface the
                // error verbatim. For the background tick, record the failure into
                // the shared reachability source of truth (arming/widening its
                // backoff, and eventually Dormant) and stop re-dialing every 30s:
                // log the down transition once (warn), stay quiet (debug) for the
                // repeats, and report it as a skip so the pull loop doesn't re-warn
                // each tick. When the peer returns, the first post-window fetch
                // succeeds, clears the reachability state, and the liveness
                // refresher fires the catch-up hook.
                if forced {
                    reports.push(PeerSyncReport {
                        peer_id: p.peer_id,
                        hostname: p.hostname,
                        status: "error".into(),
                        merged: 0,
                        error: Some(format!("fetch_roots: {e:#}")),
                        skip_reason: None,
                        duration_ms: elapsed(),
                    });
                    continue;
                }
                let _outcome = utils::reachability::record_probe(&p.peer_id, false, started);
                let fails = utils::reachability::reachability(&p.peer_id)
                    .map_or(1, |s| s.consecutive_failures);
                if fails <= 1 {
                    warn!(
                        "[replicate.pull] {} unreachable ({e:#}) — backing off",
                        p.hostname
                    );
                } else {
                    debug!(
                        "[replicate.pull] {} still unreachable — {fails} consecutive failures",
                        p.hostname
                    );
                }
                reports.push(PeerSyncReport {
                    peer_id: p.peer_id,
                    hostname: p.hostname,
                    status: "skipped".into(),
                    merged: 0,
                    error: None,
                    skip_reason: Some("unreachable (reachability backoff)".into()),
                    duration_ms: elapsed(),
                });
                continue;
            }
        };
        // fetch_roots succeeded → the peer is reachable. Record it in the shared
        // source of truth so all loops agree and any backoff clears. If THIS loop
        // is the one that observed the down→up transition, fire the catch-up hook
        // — whichever loop sees the transition first "consumes" it, so each must
        // fire. The hook runs the catch-up on a detached task, so this is not a
        // re-entrant `sync_now` within the current tick.
        if utils::reachability::record_probe(&p.peer_id, true, started).became_reachable {
            utils::reachability::notify_reachable(&p.peer_id);
        }
        let local_roots = crate::pool::with_pooled_or_open(|conn| {
            crate::replicate::roots_for_peer(conn, &p.peer_id)
        })?;
        if local_roots == remote_roots {
            clear_backoff(&p.peer_id);
            reports.push(PeerSyncReport {
                peer_id: p.peer_id,
                hostname: p.hostname,
                status: "in_sync".into(),
                merged: 0,
                error: None,
                skip_reason: None,
                duration_ms: elapsed(),
            });
            continue;
        }
        let report = match t.fetch(&p).await {
            Ok(bundle) => {
                match crate::pool::with_pooled_or_open(|conn| {
                    ::replicate::replicate_table::with_merge_peer(&p.peer_id, || {
                        crate::replicate::merge_bundle(conn, bundle)
                    })
                }) {
                    Ok(0) => PeerSyncReport {
                        peer_id: p.peer_id.clone(),
                        hostname: p.hostname.clone(),
                        status: "in_sync".into(),
                        merged: 0,
                        error: None,
                        skip_reason: None,
                        duration_ms: elapsed(),
                    },
                    Ok(n) => PeerSyncReport {
                        peer_id: p.peer_id.clone(),
                        hostname: p.hostname.clone(),
                        status: "merged".into(),
                        merged: n,
                        error: None,
                        skip_reason: None,
                        duration_ms: elapsed(),
                    },
                    Err(e) => PeerSyncReport {
                        peer_id: p.peer_id.clone(),
                        hostname: p.hostname.clone(),
                        status: "error".into(),
                        merged: 0,
                        error: Some(format!("merge: {e:#}")),
                        skip_reason: None,
                        duration_ms: elapsed(),
                    },
                }
            }
            Err(e) => PeerSyncReport {
                peer_id: p.peer_id.clone(),
                hostname: p.hostname.clone(),
                status: "error".into(),
                merged: 0,
                error: Some(format!("fetch: {e:#}")),
                skip_reason: None,
                duration_ms: elapsed(),
            },
        };
        let fetch_errored = report.status == "error";
        reports.push(report);

        // Divergence detected (remote≠local roots): we just pulled from them
        // to repair our side; also push to them so theirs converges too. This
        // is the row-level "loser overwrites" anti-entropy from the design.
        // LWW inside merge_bundle decides the actual winner on each side.
        if !fetch_errored {
            let bundle = crate::pool::with_pooled_or_open(crate::replicate::export_all)?;
            if let Err(e) = t.push(&p, &bundle).await {
                debug!(
                    "[replicate.repair] mutual-push to {} failed: {e:#}",
                    p.hostname
                );
            }
        }

        // Recompute our roots (cheap — merge_bundle invalidated only what it
        // changed) and decide whether this peer converged. If it STILL diverges,
        // a row is failing to reconcile (poison merge, or LWW where our side is
        // simply newer and awaits their next pull) — back the peer off so we
        // don't re-fetch its whole bundle every tick. Convergence clears it.
        let local_roots = crate::pool::with_pooled_or_open(|conn| {
            crate::replicate::roots_for_peer(conn, &p.peer_id)
        })?;
        if local_roots == remote_roots {
            clear_backoff(&p.peer_id);
        } else {
            let (delay, first) = bump_backoff(&p.peer_id, started);
            if first {
                warn!(
                    "[replicate] still diverging from {} after merge — backing off {}s (poison row or unconverged LWW?)",
                    p.hostname,
                    delay.as_secs()
                );
            } else {
                debug!(
                    "[replicate] {} still diverging — backoff now {}s",
                    p.hostname,
                    delay.as_secs()
                );
            }
        }
    }
    Ok(reports)
}

/// Push the current local bundle to every paired peer in parallel.
pub async fn push_now() -> Result<()> {
    let Some(t) = transport() else { return Ok(()) };
    // Share one bundle across all peer pushes instead of cloning the whole
    // export per peer — the export can be large on write-heavy hosts.
    let bundle = Arc::new(crate::pool::with_pooled_or_open(
        crate::replicate::export_all,
    )?);
    let peers = t.list_peers().await?;
    let now = Instant::now();
    let mut handles = Vec::with_capacity(peers.len());
    for p in peers {
        if p.pinned_fp.is_none() {
            continue;
        }
        // Reachability gate (shared authority, mirrors sync_now). Without it the
        // automatic push fans out to every peer on each local write — including a
        // permanently-offline one (e.g. a sleeping edge node) — rebuilding TLS
        // state per failed dial. That busy-retry is the #386 churn / RSS climb.
        // A recovered peer is caught up by the periodic sync_now mutual-push.
        if !utils::reachability::should_dial(&p.peer_id, now) {
            continue;
        }
        let t = Arc::clone(&t);
        let bundle = Arc::clone(&bundle);
        handles.push(tokio::spawn(async move {
            // Record the push outcome in the shared reachability table so a
            // push-only peer (one we never pull/sync from) still accrues its
            // failure streak. Without this, should_dial's gate above never fires
            // for such a peer and every local write re-dials the dead node (#490).
            let ok = match t.push(&p, bundle.as_ref()).await {
                Ok(n) => {
                    debug!("[replicate.push] {} accepted {n} row(s)", p.hostname);
                    true
                }
                Err(e) => {
                    warn!("[replicate.push] push to {} failed: {e:#}", p.hostname);
                    false
                }
            };
            let _outcome = utils::reachability::record_probe(&p.peer_id, ok, now);
        }));
    }
    for h in handles {
        drop(h.await);
    }
    Ok(())
}

pub fn merge_into_local(peer: &str, bundle: BTreeMap<String, Value>) -> Result<usize> {
    crate::pool::with_pooled_or_open(|conn| {
        ::replicate::replicate_table::with_merge_peer(peer, || {
            crate::replicate::merge_bundle(conn, bundle)
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    /// In-memory transport stand-in. Mutable inner state so each test can
    /// reconfigure between calls without re-installing the global slot.
    #[derive(Default)]
    struct FakeInner {
        peers: Vec<TransportPeer>,
        remote_roots: BTreeMap<String, String>,
        remote_bundle: BTreeMap<String, Value>,
        fetch_roots_err: bool,
        fetch_err: bool,
        push_err: bool,
        push_log: Vec<String>,
        fetch_roots_calls: usize,
        fetch_calls: usize,
    }

    #[derive(Default)]
    struct FakeTransport(Mutex<FakeInner>);

    impl FakeTransport {
        fn with(inner: FakeInner) -> Arc<Self> {
            Arc::new(Self(Mutex::new(inner)))
        }
        fn set(&self, inner: FakeInner) {
            *self.0.lock().unwrap() = inner;
        }
        fn snapshot<R>(&self, f: impl FnOnce(&FakeInner) -> R) -> R {
            f(&self.0.lock().unwrap())
        }
    }

    #[async_trait]
    impl ReplicationTransport for FakeTransport {
        async fn list_peers(&self) -> Result<Vec<TransportPeer>> {
            Ok(self.0.lock().unwrap().peers.clone())
        }
        async fn push(
            &self,
            peer: &TransportPeer,
            _bundle: &BTreeMap<String, Value>,
        ) -> Result<usize> {
            let mut g = self.0.lock().unwrap();
            g.push_log.push(peer.hostname.clone());
            let push_err = g.push_err;
            drop(g);
            if push_err {
                anyhow::bail!("push failed");
            }
            Ok(0)
        }
        async fn fetch(&self, _peer: &TransportPeer) -> Result<BTreeMap<String, Value>> {
            let mut g = self.0.lock().unwrap();
            g.fetch_calls += 1;
            if g.fetch_err {
                anyhow::bail!("fetch failed");
            }
            Ok(g.remote_bundle.clone())
        }
        async fn fetch_roots(&self, _peer: &TransportPeer) -> Result<BTreeMap<String, String>> {
            let mut g = self.0.lock().unwrap();
            g.fetch_roots_calls += 1;
            if g.fetch_roots_err {
                anyhow::bail!("fetch_roots failed");
            }
            Ok(g.remote_roots.clone())
        }
    }

    fn peer(host: &str, pinned: Option<&str>) -> TransportPeer {
        TransportPeer {
            peer_id: host.into(),
            hostname: host.into(),
            addr: format!("10.0.0.{host}"),
            pinned_fp: pinned.map(String::from),
        }
    }

    // Engine reads transport via a process-global OnceLock. Tests install a
    // forwarding shim once; each test swaps the active FakeTransport into a
    // Mutex slot that the shim reads from. The shim is registered on first
    // use and stays for the process lifetime — clean enough for unit tests.
    fn current_slot() -> &'static Mutex<Option<Arc<FakeTransport>>> {
        static SLOT: OnceLock<Mutex<Option<Arc<FakeTransport>>>> = OnceLock::new();
        SLOT.get_or_init(|| Mutex::new(None))
    }

    struct Shim;

    #[async_trait]
    impl ReplicationTransport for Shim {
        async fn list_peers(&self) -> Result<Vec<TransportPeer>> {
            let f = Arc::clone(
                current_slot()
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .as_ref()
                    .expect("engine test ran without with_engine slot installed"),
            );
            f.list_peers().await
        }
        async fn push(&self, p: &TransportPeer, b: &BTreeMap<String, Value>) -> Result<usize> {
            let f = Arc::clone(
                current_slot()
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .as_ref()
                    .expect("engine test ran without with_engine slot installed"),
            );
            f.push(p, b).await
        }
        async fn fetch(&self, p: &TransportPeer) -> Result<BTreeMap<String, Value>> {
            let f = Arc::clone(
                current_slot()
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .as_ref()
                    .expect("engine test ran without with_engine slot installed"),
            );
            f.fetch(p).await
        }
        async fn fetch_roots(&self, p: &TransportPeer) -> Result<BTreeMap<String, String>> {
            let f = Arc::clone(
                current_slot()
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .as_ref()
                    .expect("engine test ran without with_engine slot installed"),
            );
            f.fetch_roots(p).await
        }
    }

    /// Register the test Shim engine exactly once. `register` errors when an
    /// engine is already installed; that's the expected path on the 2nd+
    /// engine test in this module. Guarding with `Once` ensures the first
    /// register panics on real failures and later calls are no-ops.
    fn install_shim_once() {
        static ONCE: std::sync::Once = std::sync::Once::new();
        ONCE.call_once(|| {
            register(Arc::new(Shim)).expect("register test shim engine");
        });
    }

    /// Process-wide serializer for engine tests. The `Shim` reads transport
    /// state through a single global slot, so two tests running in parallel
    /// would trample each other (one sets `Some(fake_a)` mid-await while the
    /// other expects `Some(fake_b)`). Each engine test acquires this for the
    /// duration of its body. `tokio::sync::Mutex` lets us hold it across
    /// `.await` points; poison recovery isn't needed since panics simply
    /// drop the guard.
    fn engine_test_lock() -> &'static tokio::sync::Mutex<()> {
        static L: OnceLock<tokio::sync::Mutex<()>> = OnceLock::new();
        L.get_or_init(|| tokio::sync::Mutex::new(()))
    }

    async fn with_engine<F, Fut>(fake: Arc<FakeTransport>, body: F)
    where
        F: FnOnce(Arc<FakeTransport>) -> Fut,
        Fut: Future<Output = ()>,
    {
        let _guard = engine_test_lock().lock().await;
        install_shim_once();
        // Backoff state is process-global and keyed by peer_id, which tests
        // reuse ("alpha", …). Clear it so each test starts from a clean slate:
        // the local divergence backoff and the shared reachability table both.
        peer_backoff().lock().unwrap().clear();
        utils::reachability::retain_only(&std::collections::HashSet::new());
        // Recover from any prior-test panic that left the slot Mutex poisoned.
        let slot = current_slot();
        {
            let mut g = slot
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            *g = Some(Arc::clone(&fake));
        }
        let tmp = tempfile::tempdir().unwrap();
        let db_path = tmp.path().join("orca.db");
        crate::with_db_path(db_path, body(fake)).await;
        let mut g = slot
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *g = None;
    }

    #[tokio::test(flavor = "current_thread")]
    async fn sync_now_skips_peer_with_no_pinned_fp() {
        let fake = FakeTransport::with(FakeInner {
            peers: vec![peer("alpha", None)],
            ..Default::default()
        });
        with_engine(fake, |f| async move {
            let reports = sync_now(None).await.unwrap();
            assert_eq!(reports.len(), 1);
            assert_eq!(reports[0].status, "skipped");
            assert!(reports[0].skip_reason.is_some());
            f.snapshot(|i| {
                assert_eq!(i.fetch_roots_calls, 0);
                assert_eq!(i.fetch_calls, 0);
            });
        })
        .await;
    }

    #[tokio::test(flavor = "current_thread")]
    async fn sync_now_in_sync_when_roots_match_skips_fetch() {
        let fake = FakeTransport::with(FakeInner {
            peers: vec![peer("alpha", Some("fp"))],
            ..Default::default()
        });
        with_engine(fake, |f| async move {
            let conn = crate::open_default().unwrap();
            crate::testing::fx_insert(&conn, "u1", "scott", "h", "2026-01-01T00:00:00Z");
            let local = crate::replicate::roots(&conn).unwrap();
            drop(conn);
            f.set(FakeInner {
                peers: vec![peer("alpha", Some("fp"))],
                remote_roots: local,
                ..Default::default()
            });
            let r = sync_now(None).await.unwrap();
            assert_eq!(r.len(), 1);
            assert_eq!(r[0].status, "in_sync");
            assert_eq!(r[0].merged, 0);
            f.snapshot(|i| {
                assert_eq!(i.fetch_roots_calls, 1);
                assert_eq!(i.fetch_calls, 0, "matching roots must skip fetch");
            });
        })
        .await;
    }

    fn owned_display_row(conn: &rusqlite::Connection, owner: &str, json: &str) {
        crate::settings::set(conn, crate::config_store::LOCAL_SYSTEM_ID_SETTING, owner).unwrap();
        crate::config_store::set(conn, owner, owner, "display", "target", json, owner).unwrap();
    }

    fn mirror_rows_of(conn: &rusqlite::Connection, donor: &rusqlite::Connection, owner: &str) {
        for r in crate::config_store::export_owned_by(donor, owner).unwrap() {
            crate::config_store::upsert_mesh_row(
                conn,
                &r.host_owner,
                &r.noun,
                &r.name,
                &r.json,
                &r.updated_at,
                &r.updated_by,
                true,
                &r.uuidv7,
            )
            .unwrap();
        }
    }

    #[tokio::test(flavor = "current_thread")]
    async fn a_peer_whose_owned_config_this_host_holds_is_in_sync() {
        let donor = crate::testing::test_conn();
        owned_display_row(&donor, "alpha", r#"{"v":1}"#);
        let fake = FakeTransport::with(FakeInner {
            peers: vec![peer("alpha", Some("fp"))],
            ..Default::default()
        });
        with_engine(fake, |f| async move {
            let conn = crate::open_default().unwrap();
            mirror_rows_of(&conn, &donor, "alpha");
            let mut remote_roots = crate::replicate::roots(&conn).unwrap();
            remote_roots.extend(
                crate::replicate::roots(&donor)
                    .unwrap()
                    .into_iter()
                    .filter(|(entity, _)| entity == "config_rows"),
            );
            drop(conn);
            f.set(FakeInner {
                peers: vec![peer("alpha", Some("fp"))],
                remote_roots: remote_roots.clone(),
                ..Default::default()
            });
            let r = sync_now(None).await.unwrap();
            assert_eq!(r[0].status, "in_sync");
            f.snapshot(|i| assert_eq!(i.fetch_calls, 0));

            owned_display_row(&donor, "alpha", r#"{"v":2}"#);
            remote_roots.extend(
                crate::replicate::roots(&donor)
                    .unwrap()
                    .into_iter()
                    .filter(|(entity, _)| entity == "config_rows"),
            );
            f.set(FakeInner {
                peers: vec![peer("alpha", Some("fp"))],
                remote_roots,
                ..Default::default()
            });
            sync_now(None).await.unwrap();
            f.snapshot(|i| assert_eq!(i.fetch_calls, 1));
        })
        .await;
    }

    #[tokio::test(flavor = "current_thread")]
    async fn sync_now_merges_and_mutual_pushes_on_divergence() {
        // Remote has a row our local doesn't — roots differ, we fetch, merge,
        // then push back.
        let donor = crate::testing::test_conn();
        crate::testing::fx_insert(&donor, "u1", "scott", "h", "2026-01-01T00:00:00Z");
        let remote_bundle = crate::replicate::export_all(&donor).unwrap();
        let remote_roots = crate::replicate::roots(&donor).unwrap();

        let fake = FakeTransport::with(FakeInner {
            peers: vec![peer("alpha", Some("fp"))],
            remote_roots,
            remote_bundle,
            ..Default::default()
        });
        with_engine(fake, |f| async move {
            let r = sync_now(None).await.unwrap();
            assert_eq!(r.len(), 1);
            assert_eq!(r[0].status, "merged");
            assert_eq!(r[0].merged, 1);
            f.snapshot(|i| {
                assert_eq!(i.fetch_roots_calls, 1);
                assert_eq!(i.fetch_calls, 1);
                assert_eq!(i.push_log, vec!["alpha".to_owned()]);
            });
        })
        .await;
    }

    #[tokio::test(flavor = "current_thread")]
    async fn sync_now_filters_by_peer() {
        let fake = FakeTransport::with(FakeInner {
            peers: vec![
                peer("alpha", Some("fp")),
                peer("beta", Some("fp")),
                peer("gamma", Some("fp")),
            ],
            ..Default::default()
        });
        with_engine(fake, |_f| async move {
            let r = sync_now(Some("beta")).await.unwrap();
            assert_eq!(r.len(), 1);
            assert_eq!(r[0].hostname, "beta");
        })
        .await;
    }

    #[tokio::test(flavor = "current_thread")]
    async fn sync_now_forced_surfaces_fetch_roots_error_but_background_backs_off() {
        let fake = FakeTransport::with(FakeInner {
            peers: vec![peer("alpha", Some("fp"))],
            fetch_roots_err: true,
            ..Default::default()
        });
        with_engine(fake, |f| async move {
            // An operator force-refresh (`orca system mesh update --action sync --peer alpha`) surfaces the error.
            let forced = sync_now(Some("alpha")).await.unwrap();
            assert_eq!(forced.len(), 1);
            assert_eq!(forced[0].status, "error");
            assert!(forced[0].error.as_ref().unwrap().contains("fetch_roots"));

            // The background tick (no filter) does NOT re-error every tick: it
            // arms the reachability backoff and reports a skip so a dead peer
            // stops being re-dialed. (The forced call above didn't arm backoff.)
            let first = sync_now(None).await.unwrap();
            assert_eq!(first.len(), 1);
            assert_eq!(first[0].status, "skipped");
            assert!(first[0].error.is_none());
            assert!(
                first[0]
                    .skip_reason
                    .as_deref()
                    .unwrap()
                    .contains("unreachable")
            );

            // The very next tick is now inside the backoff window → still skipped,
            // short-circuited before any dial (fetch_roots not called again).
            let second = sync_now(None).await.unwrap();
            assert_eq!(second[0].status, "skipped");
            assert!(
                second[0]
                    .skip_reason
                    .as_deref()
                    .unwrap()
                    .contains("unreachable")
            );
            f.snapshot(|i| {
                // forced call + first background tick each dialed once; the
                // in-backoff second tick short-circuits without dialing.
                assert_eq!(
                    i.fetch_roots_calls, 2,
                    "the in-backoff tick must not re-dial fetch_roots"
                );
            });
        })
        .await;
    }

    #[tokio::test(flavor = "current_thread")]
    async fn sync_now_returns_error_when_bundle_fetch_fails() {
        let donor = crate::testing::test_conn();
        crate::testing::fx_insert(&donor, "u1", "x", "h", "2026-01-01T00:00:00Z");
        let diverging_roots = crate::replicate::roots(&donor).unwrap();

        let fake = FakeTransport::with(FakeInner {
            peers: vec![peer("alpha", Some("fp"))],
            remote_roots: diverging_roots,
            fetch_err: true,
            ..Default::default()
        });
        with_engine(fake, |_f| async move {
            let r = sync_now(None).await.unwrap();
            assert_eq!(r[0].status, "error");
            assert!(r[0].error.as_ref().unwrap().contains("fetch"));
        })
        .await;
    }

    #[tokio::test(flavor = "current_thread")]
    async fn push_now_fans_out_to_peers_with_pinned_fp_only() {
        let fake = FakeTransport::with(FakeInner {
            peers: vec![
                peer("alpha", Some("fp")),
                peer("beta", None), // no fp -> skipped
                peer("gamma", Some("fp")),
            ],
            ..Default::default()
        });
        with_engine(fake, |f| async move {
            push_now().await.unwrap();
            let mut log = f.snapshot(|i| i.push_log.clone());
            log.sort();
            assert_eq!(log, vec!["alpha".to_owned(), "gamma".to_owned()]);
        })
        .await;
    }

    #[tokio::test(flavor = "current_thread")]
    async fn push_now_skips_peer_in_reachability_backoff() {
        // A peer that just failed a probe is in Backoff (retry window in the
        // future), so should_dial() is false and the automatic push must skip it
        // — the #386 fix (an offline edge peer no longer gets a push, and a TLS
        // dial, on every local write). A never-probed peer stays pushable.
        // nextest runs each test in its own process, so the global reachability
        // table is isolated here.
        let fake = FakeTransport::with(FakeInner {
            peers: vec![peer("alive", Some("fp")), peer("dead", Some("fp"))],
            ..Default::default()
        });
        with_engine(fake, |f| async move {
            // Drive the state INSIDE the body — with_engine clears the shared
            // reachability table at setup. Five failures graduate "dead" to
            // Dormant (unambiguously not dial-eligible); "alive" stays untouched.
            let now = Instant::now();
            for _ in 0..5 {
                let _outcome = utils::reachability::record_probe("dead", false, now);
            }
            assert!(
                !utils::reachability::should_dial("dead", now),
                "precondition: dormant peer must not be dial-eligible"
            );
            push_now().await.unwrap();
            let log = f.snapshot(|i| i.push_log.clone());
            assert_eq!(
                log,
                vec!["alive".to_owned()],
                "reachability-backed-off peer must be skipped"
            );
        })
        .await;
    }

    #[tokio::test(flavor = "current_thread")]
    async fn push_now_records_failure_and_stops_dialing_push_only_peer() {
        // A push-only peer (we never pull/sync from it) that fails must still
        // accrue its reachability streak from push_now alone, so the should_dial
        // gate suppresses it instead of re-dialing on every local write (#490).
        // Pre-fix, push_now only logged the error and never called record_probe,
        // so a fresh push-only peer stayed forever dial-eligible. push_err makes
        // every push fail. (Driving to Dormant needs time to advance past the
        // backoff window, which push_now can't do with real Instants, so we
        // assert the recorded transition — the load-bearing invariant.)
        let fake = FakeTransport::with(FakeInner {
            peers: vec![peer("edge", Some("fp"))],
            push_err: true,
            ..Default::default()
        });
        with_engine(fake, |f| async move {
            // Seed INSIDE the body — with_engine clears the shared table at setup.
            // A fresh, never-probed peer is dial-eligible.
            assert!(
                utils::reachability::should_dial("edge", Instant::now()),
                "precondition: a fresh push-only peer is dialable"
            );
            // One failing push_now must attempt the peer once and record the miss.
            push_now().await.unwrap();
            assert_eq!(
                f.snapshot(|i| i.push_log.clone()),
                vec!["edge".to_owned()],
                "the failing push must have attempted the peer"
            );
            // The recorded failure armed Backoff, so within its window the gate
            // now suppresses the peer — proving push_now called record_probe.
            let later = Instant::now() + Duration::from_secs(1);
            assert!(
                !utils::reachability::should_dial("edge", later),
                "push_now must record the failure so the reachability gate fires"
            );
            // A subsequent push_now inside the backoff window skips the peer.
            push_now().await.unwrap();
            assert_eq!(
                f.snapshot(|i| i.push_log.len()),
                1,
                "backed-off push-only peer must no longer be dialed"
            );
        })
        .await;
    }

    #[tokio::test(flavor = "current_thread")]
    async fn merge_into_local_persists_a_bundle() {
        let donor = crate::testing::test_conn();
        crate::testing::fx_insert(&donor, "u1", "bob", "h", "2026-01-01T00:00:00Z");
        let bundle = crate::replicate::export_all(&donor).unwrap();

        let tmp = tempfile::tempdir().unwrap();
        let db_path = tmp.path().join("orca.db");
        crate::with_db_path(db_path.clone(), async {
            let n = merge_into_local("peer", bundle).unwrap();
            assert_eq!(n, 1);
            let conn = crate::open_default().unwrap();
            let id = crate::testing::fx_find(&conn, "bob").unwrap().0;
            assert_eq!(id, "u1");
        })
        .await;
    }

    #[tokio::test(flavor = "current_thread")]
    async fn merge_into_local_audits_rejections_with_the_peer_id() {
        let donor = crate::testing::test_conn();
        crate::testing::fx_insert(&donor, "u9", "eve", "h", "9999-01-01T00:00:00Z");
        let bundle = crate::replicate::export_all(&donor).unwrap();
        let tmp = tempfile::tempdir().unwrap();
        crate::with_db_path(tmp.path().join("orca.db"), async {
            assert_eq!(merge_into_local("peer-e2e", bundle).unwrap(), 0);
        })
        .await;
        assert!(
            ::replicate::replicate_table::rejection_counts().contains_key(&(
                "peer-e2e".into(),
                "replica_fixture".into(),
                "lww too far in the future".into()
            ))
        );
    }

    #[tokio::test(flavor = "current_thread")]
    async fn sync_now_backs_off_peer_that_never_converges() {
        // Peer advertises a root we can't reach (its bundle is empty, so our
        // merge lands nothing and we stay diverged) — the poison-row shape.
        let mut diverged = BTreeMap::new();
        diverged.insert("replica_fixture".to_owned(), "deadbeef".to_owned());
        let fake = FakeTransport::with(FakeInner {
            peers: vec![peer("stuck-peer", Some("fp"))],
            remote_roots: diverged.clone(),
            remote_bundle: BTreeMap::new(), // merges 0 rows → never converges
            ..Default::default()
        });
        with_engine(fake, |f| async move {
            // First tick: fetch_roots + fetch + merge(0), still diverged → backoff.
            let r1 = sync_now(None).await.unwrap();
            assert_eq!(r1[0].status, "in_sync", "empty bundle merges 0 rows");
            f.snapshot(|i| assert_eq!(i.fetch_roots_calls, 1));

            // Second tick: peer is backed off → skipped BEFORE any round-trip.
            let r2 = sync_now(None).await.unwrap();
            assert_eq!(r2[0].status, "skipped");
            assert!(r2[0].skip_reason.as_ref().unwrap().contains("diverging"));
            f.snapshot(|i| {
                assert_eq!(i.fetch_roots_calls, 1, "backed-off peer must not re-fetch");
                assert_eq!(i.fetch_calls, 1, "no second bundle fetch while backed off");
            });

            // Force-refresh (explicit peer filter) bypasses the backoff window.
            let r3 = sync_now(Some("stuck-peer")).await.unwrap();
            assert_ne!(r3[0].status, "skipped", "forced sync ignores backoff");
            f.snapshot(|i| assert_eq!(i.fetch_roots_calls, 2, "forced sync re-fetches"));
        })
        .await;
    }

    #[tokio::test(flavor = "current_thread")]
    async fn roots_are_memoized_until_invalidated() {
        let fake = FakeTransport::with(FakeInner::default());
        with_engine(fake, |_f| async move {
            let conn = crate::open_default().unwrap();
            crate::testing::fx_insert(&conn, "u1", "scott", "h", "2026-01-01T00:00:00Z");
            let r1 = crate::replicate::roots(&conn).unwrap();

            // Mutate rows behind the cache's back (no notify_write). The memo
            // must still return the cached root — this is why every origin write
            // MUST route through notify_write to stay correct.
            conn.execute("DELETE FROM replica_fixture", []).unwrap();
            let r2 = crate::replicate::roots(&conn).unwrap();
            assert_eq!(
                r1.get("replica_fixture"),
                r2.get("replica_fixture"),
                "served from memo"
            );

            // Explicit invalidation forces a recompute reflecting the delete.
            crate::replicate::invalidate_root("replica_fixture");
            let r3 = crate::replicate::roots(&conn).unwrap();
            assert_ne!(
                r1.get("replica_fixture"),
                r3.get("replica_fixture"),
                "recomputed after invalidate"
            );
        })
        .await;
    }

    #[test]
    fn peer_sync_report_omits_none_fields_in_json() {
        let r = PeerSyncReport {
            peer_id: "p".into(),
            hostname: "h".into(),
            status: "in_sync".into(),
            merged: 0,
            error: None,
            skip_reason: None,
            duration_ms: 1,
        };
        let s = serde_json::to_string(&r).unwrap();
        assert!(!s.contains("\"error\""), "error: null leaked: {s}");
        assert!(!s.contains("\"skip_reason\""), "skip_reason: null leaked");
    }
}
