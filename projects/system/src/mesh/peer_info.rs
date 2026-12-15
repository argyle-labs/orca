//! On-demand, per-peer observed-state cache.
//!
//! Replaces the three eager peer-telemetry loops (host_status sync puller +
//! fleet subscription replica, `system.detail` probe, `system.update` probe)
//! that used to poll every peer on a timer and mirror the results into DB
//! tables. Under the data-classification law, observed/telemetry state is NOT
//! synced across the mesh: each node answers live queries about *itself*, and a
//! consumer (e.g. `system.list`) fetches what it needs ON DEMAND, caching the
//! result in memory with a short per-datum TTL and a force-refresh escape.
//!
//! Nothing here is persisted — the cache is rebuilt lazily on the next read
//! after a restart. Cardinality is bounded by live peers via [`remove`] /
//! [`retain_only`], wired into the peer-retirement and reconcile paths.

use std::collections::HashMap;
use std::sync::{LazyLock, RwLock};
use std::time::{Duration, Instant};

use crate::system::SystemStatusReport;
use anyhow::{Context, Result};
use contract::swr::Swr;

/// TTL for a peer's `system.detail` snapshot (runtime fields + OS SystemInfo).
/// Medium: `system.detail` is the heavier call (storage walk, diagnostics), and
/// the fields it carries — version/mode/channel and the OS snapshot — change
/// only on an update or gradual resource drift. A force-refresh (post-update)
/// bypasses this, so 120s is fine for the passive dashboard path.
pub const DETAIL_TTL: Duration = Duration::from_secs(120);

/// TTL for a peer's `system.update` result. Long: update availability only
/// changes when an operator applies an update or a new release lands upstream,
/// and the fetch fans out to GitHub. 10 minutes keeps it cheap.
pub const UPDATE_TTL: Duration = Duration::from_secs(600);

/// TTL floor for the most volatile run-state view. Reserved for callers that
/// want a near-live status read; the detail fetch accepts an explicit TTL so a
/// caller can request this shorter window when freshness matters.
pub const HOST_STATUS_TTL: Duration = Duration::from_secs(15);

/// TTL for a peer's liveness datum (reachability + version). Short — it is the
/// most volatile field and it backs the thin `system.list` roster.
/// A background refresher repopulates it on an interval; the READ path serves
/// whatever is cached and NEVER dials, so the roster read stays within the
/// latency budget. Slightly longer than the refresh interval so a single missed
/// tick doesn't blank the roster.
pub const PING_TTL: Duration = Duration::from_secs(30);

/// One cached value with the monotonic instant it was fetched.
#[derive(Clone)]
struct CacheEntry<T> {
    value: T,
    fetched_at: Instant,
}

/// Pure freshness decision — extracted so the TTL logic is unit-testable
/// without a network round-trip or a mockable clock.
fn is_fresh(fetched_at: Instant, now: Instant, ttl: Duration) -> bool {
    now.duration_since(fetched_at) < ttl
}

static DETAIL_CACHE: LazyLock<Swr<SystemStatusReport>> = LazyLock::new(|| Swr::new(DETAIL_TTL));

static UPDATE_CACHE: LazyLock<Swr<PeerUpdateFields>> = LazyLock::new(|| Swr::new(UPDATE_TTL));

/// The liveness slice a roster row needs: reachability + version + last probe
/// error. Populated by the background refresher, read (never fetched) on the
/// `system.list` read path.
#[derive(Clone, Default)]
pub struct PeerLiveness {
    pub reachable: bool,
    pub version: Option<String>,
    pub probe_error: Option<String>,
}

static PING_CACHE: LazyLock<RwLock<HashMap<String, CacheEntry<PeerLiveness>>>> =
    LazyLock::new(|| RwLock::new(HashMap::new()));

/// Read a peer's cached liveness WITHOUT dialing. Returns `None` when there is
/// no fresh probe result (younger than [`PING_TTL`]) — the caller then renders
/// reachability as unknown rather than paying a network round-trip on the read
/// path. This is the invariant that keeps the roster read within budget:
/// probing happens only in the background refresher, never inline.
pub fn liveness_if_fresh(peer_id: &str) -> Option<PeerLiveness> {
    if let Ok(g) = PING_CACHE.read()
        && let Some(entry) = g.get(peer_id)
        && is_fresh(entry.fetched_at, Instant::now(), PING_TTL)
    {
        return Some(entry.value.clone());
    }
    None
}

/// Store a fresh liveness probe result. Called by the background refresher after
/// each per-peer probe.
pub fn put_liveness(peer_id: &str, value: PeerLiveness) {
    if let Ok(mut g) = PING_CACHE.write() {
        g.insert(
            peer_id.to_string(),
            CacheEntry {
                value,
                fetched_at: Instant::now(),
            },
        );
    }
}

/// Re-stamp a peer's existing cached liveness as fresh WITHOUT probing. Used when
/// the refresher skips a dial because the peer is in probe-backoff: the roster
/// keeps showing the last-known state (typically `reachable:false`) instead of
/// decaying to unknown, and we still don't pay a network round-trip. No-op if we
/// have never had a result for the peer.
pub fn touch_liveness(peer_id: &str) {
    if let Ok(mut g) = PING_CACHE.write()
        && let Some(entry) = g.get_mut(peer_id)
    {
        entry.fetched_at = Instant::now();
    }
}

/// The update-state slice a `system.list` row needs, distilled from
/// `SystemUpdateOutput`. Mirrors what the retired `peer_update_state` table
/// stored, minus the DB plumbing.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PeerUpdateFields {
    pub version: Option<String>,
    pub channel: Option<String>,
    pub pinned_to: Option<String>,
    pub latest: Option<String>,
    pub update_available: bool,
    /// Wall-clock unix seconds of the successful fetch (for the UI "checked N
    /// seconds ago" age).
    pub checked_at: i64,
}

#[derive(Debug)]
pub struct Observed<T> {
    pub value: T,
    pub age: Duration,
    pub last_refresh_error: Option<String>,
}

impl<T> Observed<T> {
    #[must_use]
    pub fn reachable_within(&self, ttl: Duration) -> Option<bool> {
        if self.last_refresh_error.is_some() {
            Some(false)
        } else if self.age < ttl {
            Some(true)
        } else {
            None
        }
    }

    fn from_cached(cached: &contract::swr::Cached<T>, what: &str) -> Result<Self>
    where
        T: Clone,
    {
        let age = cached.age.unwrap_or(Duration::MAX);
        let last_refresh_error = cached.error.clone();
        let value = cached
            .value
            .as_deref()
            .ok_or_else(|| cached.missing(what))?
            .clone();
        Ok(Self {
            value,
            age,
            last_refresh_error,
        })
    }
}

fn fetch_detail(
    peer_id: &str,
) -> impl FnOnce() -> std::pin::Pin<Box<dyn Future<Output = Result<SystemStatusReport>> + Send>>
+ Send
+ 'static {
    let owned = peer_id.to_owned();
    move || {
        Box::pin(async move {
            let res =
                crate::mesh::exec_peer(&owned, "system.detail", serde_json::json!({})).await?;
            let report: SystemStatusReport =
                serde_json::from_value(res.result).context("decode system.detail response")?;
            Ok(report)
        })
    }
}

const SELF_UPDATE_PROBE_ARGS: &str = r#"{ "self_only": true }"#;

fn fetch_update(
    peer_id: &str,
) -> impl FnOnce() -> std::pin::Pin<Box<dyn Future<Output = Result<PeerUpdateFields>> + Send>>
+ Send
+ 'static {
    let owned = peer_id.to_owned();
    move || {
        Box::pin(async move {
            let res = crate::mesh::exec_peer(
                &owned,
                "system.update",
                serde_json::from_str(SELF_UPDATE_PROBE_ARGS)?,
            )
            .await?;
            let out: crate::commands::SystemUpdateOutput =
                serde_json::from_value(res.result).context("decode SystemUpdateOutput")?;
            Ok(update_fields_from_output(out))
        })
    }
}

pub(crate) async fn peer_detail(
    peer_id: &str,
    force: bool,
) -> Result<Observed<SystemStatusReport>> {
    read_or_refresh(
        &DETAIL_CACHE,
        peer_id,
        force,
        fetch_detail(peer_id),
        "system.detail",
    )
    .await
}

pub(crate) async fn peer_update(peer_id: &str, force: bool) -> Result<Observed<PeerUpdateFields>> {
    read_or_refresh(
        &UPDATE_CACHE,
        peer_id,
        force,
        fetch_update(peer_id),
        "system.update",
    )
    .await
}

pub async fn revalidate(peer_id: &str) {
    tokio::join!(
        DETAIL_CACHE.revalidate(peer_id, fetch_detail(peer_id)),
        UPDATE_CACHE.revalidate(peer_id, fetch_update(peer_id)),
    );
}

async fn read_or_refresh<T, F, Fut>(
    cache: &'static Swr<T>,
    peer_id: &str,
    force: bool,
    fetch: F,
    what: &str,
) -> Result<Observed<T>>
where
    T: Clone + Send + Sync + 'static,
    F: FnOnce() -> Fut + Send + 'static,
    Fut: Future<Output = Result<T>> + Send + 'static,
{
    let cached = if force {
        cache.refresh(peer_id, fetch).await
    } else {
        cache.read(peer_id, contract::swr::COLD_FILL, fetch).await
    };
    if force && let Some(e) = cached.error {
        anyhow::bail!("{e}");
    }
    Observed::from_cached(&cached, what)
}

/// Distill `SystemUpdateOutput` into the cached slice. `current_version` is
/// canonical (no `v` prefix); `latest` is kept verbatim from the release tag.
/// Prefer the peer's own server-side `update_available` flag so list and detail
/// views never disagree; fall back to recomputing for older peers.
fn update_fields_from_output(out: crate::commands::SystemUpdateOutput) -> PeerUpdateFields {
    let version = (!out.current_version.is_empty()).then_some(out.current_version.clone());
    let channel = (!out.channel.is_empty()).then_some(out.channel.clone());
    let latest = out.latest.clone();
    let update_available = out
        .update_available
        .unwrap_or_else(|| match (&version, &latest) {
            (Some(v), Some(l)) => crate::update_state::is_update_available(v, l),
            _ => false,
        });
    PeerUpdateFields {
        version,
        channel,
        pinned_to: out.pinned_to,
        latest,
        update_available,
        checked_at: utils::time::now().unix_seconds(),
    }
}

/// Drop a peer's cached observed-state (all datums). Called from peer-retirement
/// paths (mesh kick / leave / forget) so cardinality stays bounded by live peers.
pub fn remove(peer_id: &str) {
    DETAIL_CACHE.remove(peer_id);
    UPDATE_CACHE.remove(peer_id);
    crate::system::forget_remote_answers(peer_id);
    if let Ok(mut g) = PING_CACHE.write() {
        g.remove(peer_id);
    }
}

/// Retain only the supplied peer ids; evict everything else. Called from the
/// periodic peer reconcile to GC entries whose peer row has been removed.
pub fn retain_only(active_peer_ids: &std::collections::HashSet<String>) {
    DETAIL_CACHE.retain(|k| active_peer_ids.contains(k));
    UPDATE_CACHE.retain(|k| active_peer_ids.contains(k));
    crate::system::retain_remote_answers(active_peer_ids);
    if let Ok(mut g) = PING_CACHE.write() {
        g.retain(|k, _| active_peer_ids.contains(k));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn touch_liveness_refreshes_without_a_value_change() {
        let peer = "touch-liveness-peer";
        // No entry → touch is a no-op, still unknown.
        touch_liveness(peer);
        assert!(liveness_if_fresh(peer).is_none());
        put_liveness(
            peer,
            PeerLiveness {
                reachable: false,
                version: None,
                probe_error: Some("down".into()),
            },
        );
        touch_liveness(peer);
        let live = liveness_if_fresh(peer).expect("carried forward");
        assert!(!live.reachable);
        assert_eq!(live.probe_error.as_deref(), Some("down"));
    }

    #[test]
    fn liveness_cache_stores_and_serves_without_dialing() {
        let peer = "liveness-test-peer-a";
        // Nothing cached yet → None (caller renders reachability unknown, no dial).
        assert!(liveness_if_fresh(peer).is_none());
        put_liveness(
            peer,
            PeerLiveness {
                reachable: true,
                version: Some("0.1.7".to_string()),
                probe_error: None,
            },
        );
        let got = liveness_if_fresh(peer).expect("fresh entry served from cache");
        assert!(got.reachable);
        assert_eq!(got.version.as_deref(), Some("0.1.7"));
        // remove() must evict the liveness datum too.
        remove(peer);
        assert!(liveness_if_fresh(peer).is_none());
    }

    #[test]
    fn retain_only_evicts_stale_liveness_entries() {
        let keep = "liveness-test-keep";
        let drop_it = "liveness-test-drop";
        put_liveness(keep, PeerLiveness::default());
        put_liveness(drop_it, PeerLiveness::default());
        let active: std::collections::HashSet<String> = [keep.to_string()].into_iter().collect();
        retain_only(&active);
        assert!(liveness_if_fresh(keep).is_some());
        assert!(liveness_if_fresh(drop_it).is_none());
    }

    #[test]
    fn is_fresh_respects_ttl_boundary() {
        let base = Instant::now();
        let ttl = Duration::from_secs(30);
        // Just under TTL → fresh; at/over TTL → stale.
        assert!(is_fresh(base, base + Duration::from_secs(29), ttl));
        assert!(!is_fresh(base, base + Duration::from_secs(30), ttl));
        assert!(!is_fresh(base, base + Duration::from_secs(31), ttl));
    }

    #[test]
    fn the_update_probe_asks_each_peer_only_about_itself() {
        let decoded: crate::commands::SystemUpdateArgs =
            serde_json::from_str(SELF_UPDATE_PROBE_ARGS).expect("decodes as SystemUpdateArgs");
        assert!(decoded.self_only);
    }

    fn observed(age_secs: u64, error: Option<&str>) -> Observed<()> {
        Observed {
            value: (),
            age: Duration::from_secs(age_secs),
            last_refresh_error: error.map(str::to_owned),
        }
    }

    #[test]
    fn a_peer_is_reachable_only_on_fresh_successful_evidence() {
        assert_eq!(observed(5, None).reachable_within(DETAIL_TTL), Some(true));
        assert_eq!(observed(500, None).reachable_within(DETAIL_TTL), None);
        assert_eq!(
            observed(5, Some("refused")).reachable_within(DETAIL_TTL),
            Some(false)
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_stale_value_with_a_failed_refresh_reports_the_failure_and_its_age() {
        static CACHE: LazyLock<Swr<u32>> = LazyLock::new(|| Swr::new(Duration::from_secs(10)));
        CACHE.refresh("p", || async { Ok(1) }).await;
        tokio::time::advance(Duration::from_secs(20)).await;
        let got = read_or_refresh(
            &CACHE,
            "p",
            false,
            || async { Err(anyhow::anyhow!("connection refused")) },
            "probe",
        )
        .await
        .expect("last good value still served");
        assert_eq!(got.value, 1);
        tokio::task::yield_now().await;
        let got = read_or_refresh(&CACHE, "p", false, || async { Ok(2) }, "probe")
            .await
            .unwrap();
        assert_eq!(got.value, 1);
        assert_eq!(got.age, Duration::from_secs(20));
        assert_eq!(
            got.last_refresh_error.as_deref(),
            Some("connection refused")
        );
        assert_eq!(got.reachable_within(Duration::from_secs(10)), Some(false));
    }

    #[tokio::test(start_paused = true)]
    async fn a_forced_refresh_returns_the_new_value_or_its_error() {
        static CACHE: LazyLock<Swr<u32>> = LazyLock::new(|| Swr::new(Duration::from_mins(10)));
        CACHE.refresh("p", || async { Ok(1) }).await;
        let forced = read_or_refresh(&CACHE, "p", true, || async { Ok(2) }, "probe")
            .await
            .unwrap();
        assert_eq!(forced.value, 2);
        assert_eq!(forced.age, Duration::ZERO);
        let failed = read_or_refresh(
            &CACHE,
            "p",
            true,
            || async { Err(anyhow::anyhow!("gone")) },
            "probe",
        )
        .await;
        assert_eq!(failed.err().map(|e| e.to_string()).as_deref(), Some("gone"));
    }

    #[tokio::test(start_paused = true)]
    async fn a_cold_peer_whose_first_refresh_failed_is_an_error_not_a_value() {
        static CACHE: LazyLock<Swr<u32>> = LazyLock::new(|| Swr::new(Duration::from_mins(1)));
        let got = read_or_refresh(
            &CACHE,
            "p",
            false,
            || async { Err(anyhow::anyhow!("no route")) },
            "probe",
        )
        .await;
        assert_eq!(
            got.err().map(|e| e.to_string()).as_deref(),
            Some("no route")
        );
    }
}
