use std::collections::BTreeMap;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};
use utils::json::ReplicaJson;

use anyhow::Result;
use async_trait::async_trait;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use tracing::{debug, info, warn};

#[derive(Debug, Clone)]
pub struct TransportPeer {
    pub peer_id: String,
    pub hostname: String,
    pub addr: String,
    pub pinned_fp: Option<String>,
}

#[async_trait]
pub trait ReplicationTransport: Send + Sync + 'static {
    async fn list_peers(&self) -> Result<Vec<TransportPeer>>;
    async fn push(
        &self,
        peer: &TransportPeer,
        bundle: &BTreeMap<String, ReplicaJson>,
    ) -> Result<usize>;
    async fn fetch(&self, peer: &TransportPeer) -> Result<BTreeMap<String, ReplicaJson>>;
    async fn fetch_roots(&self, peer: &TransportPeer) -> Result<BTreeMap<String, String>>;
}

static TRANSPORT: OnceLock<Arc<dyn ReplicationTransport>> = OnceLock::new();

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

const STUCK_BACKOFF_BASE: Duration = Duration::from_secs(30);
const STUCK_BACKOFF_MAX: Duration = Duration::from_mins(10);

#[derive(Clone, Copy)]
struct BackoffState {
    until: Instant,
    streak: u32,
}

fn peer_backoff() -> &'static std::sync::Mutex<std::collections::HashMap<String, BackoffState>> {
    static BACKOFF: OnceLock<std::sync::Mutex<std::collections::HashMap<String, BackoffState>>> =
        OnceLock::new();
    BACKOFF.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
}

fn clear_backoff(peer_id: &str) {
    peer_backoff()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .remove(peer_id);
}

fn bump_backoff(peer_id: &str, now: Instant) -> (Duration, bool) {
    let mut map = peer_backoff()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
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

fn backoff_remaining(peer_id: &str, now: Instant) -> Option<Duration> {
    let map = peer_backoff()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    map.get(peer_id)
        .filter(|s| s.until > now)
        .map(|s| s.until - now)
}

#[derive(Debug)]
pub struct EngineTasks {
    pub pull: tokio::task::JoinHandle<()>,
    pub push: tokio::task::JoinHandle<()>,
    pub boot: tokio::task::JoinHandle<()>,
}

pub fn spawn() -> Option<EngineTasks> {
    let _t = transport()?;
    let pull = tokio::spawn(pull_loop());
    let push = tokio::spawn(push_loop());
    let boot = tokio::spawn(boot_anti_entropy());
    info!(
        "[replicate] engine armed — push-on-write + {}s pull backstop + boot anti-entropy",
        PULL_INTERVAL.as_secs()
    );
    Some(EngineTasks { pull, push, boot })
}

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
    let forced = peer_filter.is_some();
    let mut local_roots = crate::pool::with_pooled_or_open(crate::replicate::roots)?;
    for p in peers {
        if let Some(f) = peer_filter
            && p.hostname != f
            && p.peer_id != f
            && p.addr != f
        {
            continue;
        }
        let started = Instant::now();
        let outcome = sync_peer(t.as_ref(), &p, forced, &mut local_roots, started).await?;
        reports.push(peer_report(p, started, outcome));
    }
    Ok(reports)
}

enum SyncOutcome {
    Skipped(String),
    InSync,
    Merged(usize),
    Failed(String),
}

fn peer_report(p: TransportPeer, started: Instant, outcome: SyncOutcome) -> PeerSyncReport {
    let (status, merged, error, skip_reason) = match outcome {
        SyncOutcome::Skipped(reason) => ("skipped", 0, None, Some(reason)),
        SyncOutcome::InSync => ("in_sync", 0, None, None),
        SyncOutcome::Merged(n) => ("merged", n, None, None),
        SyncOutcome::Failed(e) => ("error", 0, Some(e), None),
    };
    PeerSyncReport {
        peer_id: p.peer_id,
        hostname: p.hostname,
        status: status.into(),
        merged,
        error,
        skip_reason,
        duration_ms: u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
    }
}

fn gate_skip_reason(p: &TransportPeer, forced: bool, started: Instant) -> Option<String> {
    if p.pinned_fp.is_none() {
        return Some("no pinned bootstrap pubkey_fp".into());
    }
    if !forced && !crate::reachability::should_dial(&p.peer_id, started) {
        let retry = crate::reachability::reachability(&p.peer_id).map_or("unreachable", |s| {
            if s.dormant() {
                "dormant"
            } else {
                "unreachable"
            }
        });
        return Some(format!("{retry} (reachability backoff)"));
    }
    if !forced && let Some(rem) = backoff_remaining(&p.peer_id, started) {
        return Some(format!("diverging, retry in {}s", rem.as_secs()));
    }
    None
}

fn unreachable_outcome(
    p: &TransportPeer,
    forced: bool,
    started: Instant,
    e: &anyhow::Error,
) -> SyncOutcome {
    if forced {
        return SyncOutcome::Failed(format!("fetch_roots: {e:#}"));
    }
    let _outcome = crate::reachability::record_probe(&p.peer_id, false, started);
    let fails = crate::reachability::reachability(&p.peer_id).map_or(1, |s| s.consecutive_failures);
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
    SyncOutcome::Skipped("unreachable (reachability backoff)".into())
}

async fn pull_and_merge(t: &dyn ReplicationTransport, p: &TransportPeer) -> SyncOutcome {
    let bundle = match t.fetch(p).await {
        Ok(bundle) => bundle,
        Err(e) => return SyncOutcome::Failed(format!("fetch: {e:#}")),
    };
    let merged = crate::pool::with_pooled_or_open(|conn| {
        ::replicate::replicate_table::with_merge_peer(&p.peer_id, || {
            crate::replicate::merge_bundle(conn, bundle)
        })
    });
    match merged {
        Ok(0) => SyncOutcome::InSync,
        Ok(n) => SyncOutcome::Merged(n),
        Err(e) => SyncOutcome::Failed(format!("merge: {e:#}")),
    }
}

async fn sync_peer(
    t: &dyn ReplicationTransport,
    p: &TransportPeer,
    forced: bool,
    local_roots: &mut BTreeMap<String, String>,
    started: Instant,
) -> Result<SyncOutcome> {
    if let Some(reason) = gate_skip_reason(p, forced, started) {
        return Ok(SyncOutcome::Skipped(reason));
    }
    let remote_roots = match t.fetch_roots(p).await {
        Ok(r) => r,
        Err(e) => return Ok(unreachable_outcome(p, forced, started, &e)),
    };
    if crate::reachability::record_probe(&p.peer_id, true, started).became_reachable {
        crate::reachability::notify_reachable(&p.peer_id);
    }
    if *local_roots == remote_roots {
        clear_backoff(&p.peer_id);
        return Ok(SyncOutcome::InSync);
    }
    let outcome = pull_and_merge(t, p).await;
    if !matches!(outcome, SyncOutcome::Failed(_)) {
        let bundle = crate::pool::with_pooled_or_open(crate::replicate::export_all)?;
        if let Err(e) = t.push(p, &bundle).await {
            debug!(
                "[replicate.repair] mutual-push to {} failed: {e:#}",
                p.hostname
            );
        }
    }
    *local_roots = crate::pool::with_pooled_or_open(crate::replicate::roots)?;
    if *local_roots == remote_roots {
        clear_backoff(&p.peer_id);
    } else {
        note_divergence(p, started);
    }
    Ok(outcome)
}

fn note_divergence(p: &TransportPeer, started: Instant) {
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

pub async fn push_now() -> Result<()> {
    let Some(t) = transport() else { return Ok(()) };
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
        if !crate::reachability::should_dial(&p.peer_id, now) {
            continue;
        }
        let t = Arc::clone(&t);
        let bundle = Arc::clone(&bundle);
        handles.push(tokio::spawn(async move {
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
            let _outcome = crate::reachability::record_probe(&p.peer_id, ok, now);
        }));
    }
    for h in handles {
        drop(h.await);
    }
    Ok(())
}

pub fn merge_into_local(peer: &str, bundle: BTreeMap<String, ReplicaJson>) -> Result<usize> {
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

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum FakeOp {
        FetchRoots,
        Fetch,
        Push,
    }

    #[derive(Default)]
    struct FakeInner {
        peers: Vec<TransportPeer>,
        remote_roots: BTreeMap<String, String>,
        remote_bundle: BTreeMap<String, ReplicaJson>,
        failing: Vec<FakeOp>,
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
            _bundle: &BTreeMap<String, ReplicaJson>,
        ) -> Result<usize> {
            let mut g = self.0.lock().unwrap();
            g.push_log.push(peer.hostname.clone());
            let push_err = g.failing.contains(&FakeOp::Push);
            drop(g);
            if push_err {
                anyhow::bail!("push failed");
            }
            Ok(0)
        }
        async fn fetch(&self, _peer: &TransportPeer) -> Result<BTreeMap<String, ReplicaJson>> {
            let mut g = self.0.lock().unwrap();
            g.fetch_calls += 1;
            if g.failing.contains(&FakeOp::Fetch) {
                anyhow::bail!("fetch failed");
            }
            Ok(g.remote_bundle.clone())
        }
        async fn fetch_roots(&self, _peer: &TransportPeer) -> Result<BTreeMap<String, String>> {
            let mut g = self.0.lock().unwrap();
            g.fetch_roots_calls += 1;
            if g.failing.contains(&FakeOp::FetchRoots) {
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
        async fn push(
            &self,
            p: &TransportPeer,
            b: &BTreeMap<String, ReplicaJson>,
        ) -> Result<usize> {
            let f = Arc::clone(
                current_slot()
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .as_ref()
                    .expect("engine test ran without with_engine slot installed"),
            );
            f.push(p, b).await
        }
        async fn fetch(&self, p: &TransportPeer) -> Result<BTreeMap<String, ReplicaJson>> {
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

    fn install_shim_once() {
        static ONCE: std::sync::Once = std::sync::Once::new();
        ONCE.call_once(|| {
            register(Arc::new(Shim)).expect("register test shim engine");
        });
    }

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
        peer_backoff()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clear();
        crate::reachability::retain_only(&std::collections::HashSet::new());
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

    #[tokio::test(flavor = "current_thread")]
    async fn sync_now_merges_and_mutual_pushes_on_divergence() {
        let donor = crate::testing::test_conn().unwrap();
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
            failing: vec![FakeOp::FetchRoots],
            ..Default::default()
        });
        with_engine(fake, |f| async move {
            let forced = sync_now(Some("alpha")).await.unwrap();
            assert_eq!(forced.len(), 1);
            assert_eq!(forced[0].status, "error");
            assert!(forced[0].error.as_ref().unwrap().contains("fetch_roots"));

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
        let donor = crate::testing::test_conn().unwrap();
        crate::testing::fx_insert(&donor, "u1", "x", "h", "2026-01-01T00:00:00Z");
        let diverging_roots = crate::replicate::roots(&donor).unwrap();

        let fake = FakeTransport::with(FakeInner {
            peers: vec![peer("alpha", Some("fp"))],
            remote_roots: diverging_roots,
            failing: vec![FakeOp::Fetch],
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
                peer("beta", None),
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
        let fake = FakeTransport::with(FakeInner {
            peers: vec![peer("alive", Some("fp")), peer("dead", Some("fp"))],
            ..Default::default()
        });
        with_engine(fake, |f| async move {
            let now = Instant::now();
            for _ in 0..5 {
                let _outcome = crate::reachability::record_probe("dead", false, now);
            }
            assert!(
                !crate::reachability::should_dial("dead", now),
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
        let fake = FakeTransport::with(FakeInner {
            peers: vec![peer("edge", Some("fp"))],
            failing: vec![FakeOp::Push],
            ..Default::default()
        });
        with_engine(fake, |f| async move {
            assert!(
                crate::reachability::should_dial("edge", Instant::now()),
                "precondition: a fresh push-only peer is dialable"
            );
            push_now().await.unwrap();
            assert_eq!(
                f.snapshot(|i| i.push_log.clone()),
                vec!["edge".to_owned()],
                "the failing push must have attempted the peer"
            );
            let later = Instant::now() + Duration::from_secs(1);
            assert!(
                !crate::reachability::should_dial("edge", later),
                "push_now must record the failure so the reachability gate fires"
            );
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
        let donor = crate::testing::test_conn().unwrap();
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
        let donor = crate::testing::test_conn().unwrap();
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
        let mut diverged = BTreeMap::new();
        diverged.insert("replica_fixture".to_owned(), "deadbeef".to_owned());
        let fake = FakeTransport::with(FakeInner {
            peers: vec![peer("stuck-peer", Some("fp"))],
            remote_roots: diverged.clone(),
            remote_bundle: BTreeMap::new(),
            ..Default::default()
        });
        with_engine(fake, |f| async move {
            let r1 = sync_now(None).await.unwrap();
            assert_eq!(r1[0].status, "in_sync", "empty bundle merges 0 rows");
            f.snapshot(|i| assert_eq!(i.fetch_roots_calls, 1));

            let r2 = sync_now(None).await.unwrap();
            assert_eq!(r2[0].status, "skipped");
            assert!(r2[0].skip_reason.as_ref().unwrap().contains("diverging"));
            f.snapshot(|i| {
                assert_eq!(i.fetch_roots_calls, 1, "backed-off peer must not re-fetch");
                assert_eq!(i.fetch_calls, 1, "no second bundle fetch while backed off");
            });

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

            conn.execute("DELETE FROM replica_fixture", []).unwrap();
            let r2 = crate::replicate::roots(&conn).unwrap();
            assert_eq!(
                r1.get("replica_fixture"),
                r2.get("replica_fixture"),
                "served from memo"
            );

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
