//! A member's power state as the rest of the mesh sees it. A member announces
//! `asleep` before it suspends and `awake` when it resumes; while it is asleep
//! every dial to it is refused before a packet leaves this host.

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use anyhow::Result;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

pub const MESH_POWER_STATE_METHOD: &str = "mesh/power-state";
const ASLEEP_PREFIX: &str = "mesh.power.asleep.";
const WAKE_TARGET_PREFIX: &str = "mesh.power.wake.";
const ANNOUNCE_TIMEOUT: Duration = Duration::from_secs(3);
/// Calls already in flight when a peer announced it is going to sleep arrive
/// during its suspend window; they prove nothing about it being awake.
const AWAKE_PROOF_GRACE_SECS: i64 = 120;

static SELF_ASLEEP: AtomicBool = AtomicBool::new(false);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum PowerState {
    Asleep,
    Awake,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", default)]
pub struct WakeTarget {
    /// MACs of the member's interfaces armed for magic-packet wake.
    pub macs: Vec<String>,
    /// Its LAN IPv4 addresses; a magic packet also goes to each one's /24
    /// broadcast so it crosses hosts with several interfaces.
    pub lan_v4: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PowerStateParams {
    pub state: PowerState,
    #[serde(default)]
    pub wake: WakeTarget,
}

#[derive(Debug)]
pub struct PeerAsleep {
    pub peer_id: String,
}

impl std::fmt::Display for PeerAsleep {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "system {} is asleep; wake it with system.power.wake",
            self.peer_id
        )
    }
}

impl std::error::Error for PeerAsleep {}

#[derive(Debug)]
pub struct SelfAsleep;

impl std::fmt::Display for SelfAsleep {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("this system announced it is going to sleep; it contacts no one until it wakes")
    }
}

impl std::error::Error for SelfAsleep {}

pub fn refuse_if_asleep(peer_id: &str) -> Result<()> {
    if SELF_ASLEEP.load(Ordering::SeqCst) {
        return Err(SelfAsleep.into());
    }
    if utils::reachability::is_asleep(peer_id) {
        return Err(PeerAsleep {
            peer_id: peer_id.to_string(),
        }
        .into());
    }
    Ok(())
}

pub fn is_asleep_error(e: &anyhow::Error) -> bool {
    e.downcast_ref::<PeerAsleep>().is_some() || e.downcast_ref::<SelfAsleep>().is_some()
}

/// Apply a peer's own announcement. Only the announcing peer's state moves.
pub fn apply_announcement(peer_id: &str, params: &PowerStateParams) -> Result<()> {
    match params.state {
        PowerState::Asleep => record_asleep(peer_id, &params.wake),
        PowerState::Awake => record_awake(peer_id),
    }
}

pub fn record_asleep(peer_id: &str, wake: &WakeTarget) -> Result<()> {
    let since = utils::time::now().unix_seconds().to_string();
    let wake_json = serde_json::to_string(wake)?;
    db::pool::with_pooled_or_open(|conn| {
        db::settings::set(conn, &format!("{ASLEEP_PREFIX}{peer_id}"), &since)?;
        if !wake.macs.is_empty() {
            db::settings::set(conn, &format!("{WAKE_TARGET_PREFIX}{peer_id}"), &wake_json)?;
        }
        Ok(())
    })?;
    utils::reachability::mark_asleep(peer_id, Instant::now());
    tracing::info!("[mesh] system {peer_id} is asleep; no traffic goes to it until it wakes");
    Ok(())
}

pub fn record_awake(peer_id: &str) -> Result<()> {
    db::pool::with_pooled_or_open(|conn| {
        db::settings::delete(conn, &format!("{ASLEEP_PREFIX}{peer_id}"))?;
        Ok(())
    })?;
    if utils::reachability::mark_awake(peer_id, Instant::now()) {
        tracing::info!("[mesh] system {peer_id} is awake");
        utils::reachability::notify_reachable(peer_id);
    }
    Ok(())
}

/// A call from a peer well after it announced sleep proves it is awake, so a
/// lost `awake` announcement cannot leave it fenced off.
pub fn observe_inbound(peer_id: &str, method: &str) {
    if method == MESH_POWER_STATE_METHOD || !utils::reachability::is_asleep(peer_id) {
        return;
    }
    let now = utils::time::now().unix_seconds();
    match asleep_since(peer_id) {
        Ok(Some(since)) if now - since < AWAKE_PROOF_GRACE_SECS => return,
        Ok(_) => {}
        Err(e) => {
            tracing::warn!("[mesh] read asleep record for {peer_id}: {e:#}");
            return;
        }
    }
    if let Err(e) = record_awake(peer_id) {
        tracing::warn!("[mesh] clear asleep for {peer_id}: {e:#}");
    }
}

/// Re-fence peers that were asleep when this daemon last stopped.
pub fn restore() -> Result<usize> {
    let rows =
        db::pool::with_pooled_or_open(|conn| db::settings::list_prefix(conn, ASLEEP_PREFIX))?;
    let now = Instant::now();
    for (key, _) in &rows {
        if let Some(peer_id) = key.strip_prefix(ASLEEP_PREFIX) {
            utils::reachability::mark_asleep(peer_id, now);
        }
    }
    Ok(rows.len())
}

pub fn asleep_since(peer_id: &str) -> Result<Option<i64>> {
    let raw = db::pool::with_pooled_or_open(|conn| {
        db::settings::get(conn, &format!("{ASLEEP_PREFIX}{peer_id}"))
    })?;
    Ok(raw.and_then(|s| s.parse().ok()))
}

pub fn wake_target(peer_id: &str) -> Result<Option<WakeTarget>> {
    let raw = db::pool::with_pooled_or_open(|conn| {
        db::settings::get(conn, &format!("{WAKE_TARGET_PREFIX}{peer_id}"))
    })?;
    raw.map(|s| serde_json::from_str(&s).map_err(Into::into))
        .transpose()
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct AnnounceResult {
    pub id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// Tell every member this one is going to sleep or has woken. Members already
/// asleep are not contacted.
// `call_mesh_method_pub` takes the JSON-RPC params opaque at the wire boundary.
#[allow(clippy::disallowed_types)]
pub async fn announce(state: PowerState, wake: WakeTarget) -> Result<Vec<AnnounceResult>> {
    if state == PowerState::Awake {
        SELF_ASLEEP.store(false, Ordering::SeqCst);
    }
    let results = send_announcement(state, wake).await;
    if state == PowerState::Asleep {
        SELF_ASLEEP.store(true, Ordering::SeqCst);
    }
    results
}

#[allow(clippy::disallowed_types)]
async fn send_announcement(state: PowerState, wake: WakeTarget) -> Result<Vec<AnnounceResult>> {
    let own = crate::host_identity::try_machine_id().unwrap_or_default();
    let params = serde_json::to_value(PowerStateParams { state, wake })?;
    let peers = db::pool::with_pooled_or_open(|conn| {
        let mut out = Vec::new();
        for p in db::mesh::list_peers(conn)? {
            if p.departed_at.is_some() || p.peer_id == own {
                continue;
            }
            let targets =
                crate::mesh::dialer::dial_targets_for_peer(conn, &p.peer_id, &p.peer_addr)
                    .unwrap_or_else(|_| vec![p.peer_addr.clone()]);
            out.push((p.peer_id, p.peer_port, targets));
        }
        Ok(out)
    })?;
    let sends = peers.into_iter().map(|(peer_id, port, targets)| {
        let params = params.clone();
        async move {
            let send = crate::mesh::dialer::try_targets_tracked(Some(&peer_id), &targets, |t| {
                let params = params.clone();
                async move {
                    crate::mesh::cli::call_mesh_method_pub(
                        &t,
                        port,
                        MESH_POWER_STATE_METHOD,
                        params,
                    )
                    .await
                }
            });
            let error = match tokio::time::timeout(ANNOUNCE_TIMEOUT, send).await {
                Ok(Ok(_)) => None,
                Ok(Err(e)) => Some(format!("{e:#}")),
                Err(_) => Some("timed out".to_string()),
            };
            AnnounceResult { id: peer_id, error }
        }
    });
    Ok(futures::future::join_all(sends).await)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn with_db<T>(f: impl FnOnce() -> T) -> T {
        let dir = tempfile::tempdir().unwrap();
        db::with_thread_db_path(&dir.path().join("power.db"), f)
    }

    fn id() -> String {
        uuid::Uuid::now_v7().to_string()
    }

    #[test]
    fn an_asleep_peer_is_refused_before_any_dial() {
        with_db(|| {
            let peer = id();
            refuse_if_asleep(&peer).unwrap();
            record_asleep(&peer, &WakeTarget::default()).unwrap();
            let err = refuse_if_asleep(&peer).unwrap_err();
            assert!(is_asleep_error(&err));
            assert!(err.to_string().contains("system.power.wake"));
            record_awake(&peer).unwrap();
            refuse_if_asleep(&peer).unwrap();
        });
    }

    #[test]
    fn the_asleep_fence_survives_a_restart() {
        with_db(|| {
            let peer = id();
            record_asleep(&peer, &WakeTarget::default()).unwrap();
            utils::reachability::remove(&peer);
            assert!(!utils::reachability::is_asleep(&peer));
            assert!(restore().unwrap() >= 1);
            assert!(utils::reachability::is_asleep(&peer));
            assert!(asleep_since(&peer).unwrap().is_some());
        });
    }

    #[test]
    fn the_wake_target_outlives_the_sleep() {
        with_db(|| {
            let peer = id();
            let wake = WakeTarget {
                macs: vec!["aa:bb:cc:dd:ee:ff".into()],
                lan_v4: vec!["10.0.0.9".into()],
            };
            record_asleep(&peer, &wake).unwrap();
            record_awake(&peer).unwrap();
            assert_eq!(wake_target(&peer).unwrap(), Some(wake));
            assert_eq!(asleep_since(&peer).unwrap(), None);
        });
    }

    fn backdate_asleep(peer: &str, secs: i64) {
        let since = utils::time::now().unix_seconds() - secs;
        db::pool::with_pooled_or_open(|conn| {
            db::settings::set(conn, &format!("{ASLEEP_PREFIX}{peer}"), &since.to_string())
        })
        .unwrap();
    }

    #[test]
    fn calls_in_flight_during_the_suspend_window_keep_the_fence() {
        with_db(|| {
            let peer = id();
            record_asleep(&peer, &WakeTarget::default()).unwrap();
            observe_inbound(&peer, "mesh/ping");
            assert!(utils::reachability::is_asleep(&peer));
            backdate_asleep(&peer, AWAKE_PROOF_GRACE_SECS - 5);
            observe_inbound(&peer, "mesh/exec");
            assert!(utils::reachability::is_asleep(&peer));
        });
    }

    #[test]
    fn a_call_after_the_grace_clears_asleep_but_the_announcement_never_does() {
        with_db(|| {
            let peer = id();
            record_asleep(&peer, &WakeTarget::default()).unwrap();
            backdate_asleep(&peer, AWAKE_PROOF_GRACE_SECS + 5);
            observe_inbound(&peer, MESH_POWER_STATE_METHOD);
            assert!(utils::reachability::is_asleep(&peer));
            observe_inbound(&peer, "mesh/ping");
            assert!(!utils::reachability::is_asleep(&peer));
        });
    }

    #[test]
    fn once_it_announced_sleep_a_member_dials_no_one_until_awake() {
        with_db(|| {
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            let peer = id();
            let targets = vec!["10.0.0.5".to_string()];
            let dialed = std::sync::atomic::AtomicU32::new(0);
            let dial = || {
                crate::mesh::dialer::try_targets_tracked(Some(&peer), &targets, |_| async {
                    dialed.fetch_add(1, Ordering::SeqCst);
                    Ok(())
                })
            };
            rt.block_on(announce(PowerState::Asleep, WakeTarget::default()))
                .unwrap();
            let refused = rt.block_on(dial()).unwrap_err();
            assert!(refused.downcast_ref::<SelfAsleep>().is_some());
            rt.block_on(announce(PowerState::Awake, WakeTarget::default()))
                .unwrap();
            rt.block_on(dial()).unwrap();
            assert_eq!(dialed.load(Ordering::SeqCst), 1);
        });
    }
}
