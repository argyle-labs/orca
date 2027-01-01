//! A member's power state as the rest of the mesh sees it. A member announces
//! `asleep` before it suspends and `awake` when it resumes; while it is asleep
//! every dial to it is refused before a packet leaves this host.

#[cfg(not(test))]
use std::sync::Mutex;
use std::time::{Duration, Instant};

use anyhow::Result;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

pub const MESH_POWER_STATE_METHOD: &str = "mesh/power-state";
const ASLEEP_PREFIX: &str = "mesh.power.asleep.";
const WAKE_TARGET_PREFIX: &str = "mesh.power.wake.";
const MODEL_PORTS_PREFIX: &str = "mesh.power.model_ports.";
const MAX_MODEL_PORTS: usize = 16;
const ANNOUNCE_TIMEOUT: Duration = Duration::from_secs(3);
/// Calls already in flight when a peer announced it is going to sleep arrive
/// during its suspend window; they prove nothing about it being awake.
const AWAKE_PROOF_GRACE_SECS: i64 = 120;
/// A member asleep longer than this is treated as gone rather than asleep, so
/// the ordinary reachability backoff takes over from the fence.
const ASLEEP_TTL_SECS: i64 = 3 * 24 * 3600;
const EXPIRY_INTERVAL: Duration = Duration::from_hours(1);
const MAX_WAKE_MACS: usize = 8;
const MAX_WAKE_LAN_V4: usize = 4;

/// How long this member refuses outbound dials after announcing sleep. Suspend
/// follows within seconds; past this the machine evidently did not sleep.
const SELF_FENCE_TTL_SECS: i64 = 60;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SelfFence {
    pub set_at_unix: i64,
    /// CLOCK_BOOTTIME minus CLOCK_MONOTONIC when the fence went up. It grows by
    /// exactly the time spent suspended, so any growth means a resume.
    pub suspend_drift_ms: i64,
}

#[cfg(not(test))]
static SELF_FENCE: Mutex<Option<SelfFence>> = Mutex::new(None);

#[cfg(not(test))]
fn with_self_fence<T>(f: impl FnOnce(&mut Option<SelfFence>) -> T) -> T {
    f(&mut SELF_FENCE.lock().unwrap_or_else(|e| e.into_inner()))
}

// Per test thread, so one test's fence never refuses another test's dials.
#[cfg(test)]
thread_local! {
    static SELF_FENCE: std::cell::RefCell<Option<SelfFence>> = const { std::cell::RefCell::new(None) };
}

#[cfg(test)]
fn with_self_fence<T>(f: impl FnOnce(&mut Option<SelfFence>) -> T) -> T {
    SELF_FENCE.with_borrow_mut(f)
}
/// One announcement at a time, in the order they were made, so a slow
/// `asleep` cannot raise the fence after a later `awake` lowered it.
static ANNOUNCE: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

#[must_use]
pub const fn fence_holds(fence: SelfFence, now_unix: i64, drift_now_ms: i64) -> bool {
    now_unix.saturating_sub(fence.set_at_unix) < SELF_FENCE_TTL_SECS
        && drift_now_ms.saturating_sub(fence.suspend_drift_ms) < 1000
}

#[cfg(target_os = "linux")]
#[must_use]
pub fn suspend_drift_ms() -> i64 {
    let read = |clock| {
        let mut ts = libc::timespec {
            tv_sec: 0,
            tv_nsec: 0,
        };
        // SAFETY: `ts` is a valid, writable timespec.
        unsafe { libc::clock_gettime(clock, &mut ts) };
        ts.tv_sec * 1000 + ts.tv_nsec / 1_000_000
    };
    read(libc::CLOCK_BOOTTIME) - read(libc::CLOCK_MONOTONIC)
}

#[cfg(not(target_os = "linux"))]
#[must_use]
pub const fn suspend_drift_ms() -> i64 {
    0
}

fn raise_self_fence() {
    let fence = SelfFence {
        set_at_unix: utils::time::now().unix_seconds(),
        suspend_drift_ms: suspend_drift_ms(),
    };
    with_self_fence(|f| *f = Some(fence));
}

pub fn lower_self_fence() {
    with_self_fence(|f| *f = None);
}

#[cfg(not(test))]
static AWAKE_OWED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

#[cfg(not(test))]
#[must_use]
pub fn awake_owed() -> bool {
    AWAKE_OWED.load(std::sync::atomic::Ordering::SeqCst)
}

#[cfg(not(test))]
fn set_awake_owed(owed: bool) {
    AWAKE_OWED.store(owed, std::sync::atomic::Ordering::SeqCst);
}

#[cfg(test)]
thread_local! {
    static AWAKE_OWED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

#[cfg(test)]
#[must_use]
pub fn awake_owed() -> bool {
    AWAKE_OWED.get()
}

#[cfg(test)]
fn set_awake_owed(owed: bool) {
    AWAKE_OWED.set(owed);
}

/// Whether this member is still fencing itself off; an expired or
/// resumed-past fence is lowered here.
#[must_use]
pub fn self_fenced() -> bool {
    with_self_fence(|fence| {
        let Some(f) = *fence else {
            return false;
        };
        if fence_holds(f, utils::time::now().unix_seconds(), suspend_drift_ms()) {
            return true;
        }
        *fence = None;
        false
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum PowerState {
    Asleep,
    Awake,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", default)]
pub struct WakeTarget {
    #[schemars(description = "MACs of the member's interfaces armed for magic-packet wake.")]
    pub macs: Vec<String>,
    #[schemars(
        description = "Its LAN IPv4 addresses. The waking member also broadcasts on each of its own networks that holds one of them."
    )]
    pub lan_v4: Vec<String>,
    #[schemars(description = "Work the member agreed to be woken for (its `wakeFor` policy).")]
    pub wake_for: Vec<String>,
    #[schemars(
        description = "Ports the member serves models on; absent leaves the recorded ones."
    )]
    pub model_ports: Option<Vec<u16>>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PowerStateParams {
    pub state: PowerState,
    #[serde(default)]
    pub wake: WakeTarget,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PowerStateAck {
    pub state: PowerState,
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
    if self_fenced() {
        return Err(SelfAsleep.into());
    }
    if utils::reachability::is_asleep(peer_id) {
        return Err(PeerAsleep {
            peer_id: peer_id.to_owned(),
        }
        .into());
    }
    Ok(())
}

#[must_use]
pub fn is_asleep_error(e: &anyhow::Error) -> bool {
    e.downcast_ref::<PeerAsleep>().is_some() || e.downcast_ref::<SelfAsleep>().is_some()
}

/// Apply a peer's own announcement. Only the announcing peer's state moves.
pub fn apply_announcement(peer_id: &str, params: &PowerStateParams) -> Result<()> {
    if let Some(ports) = &params.wake.model_ports {
        record_model_ports(peer_id, ports)?;
    }
    match params.state {
        PowerState::Asleep => record_asleep(peer_id, &params.wake),
        PowerState::Awake => record_awake(peer_id),
    }
}

/// The announcing peer controls its MAC list, so it is parsed and capped. Its
/// broadcast addresses come from what this host already knows of the peer's
/// private LAN, never from the announcement: a peer must not steer this host's
/// magic packets at another network.
pub fn sanitize_wake(asserted: &WakeTarget, known_lan_v4: &[String]) -> WakeTarget {
    let mut macs: Vec<String> = Vec::new();
    for mac in &asserted.macs {
        let Ok(octets) = crate::power::magic_packet::parse_mac(mac) else {
            continue;
        };
        let canonical = octets
            .iter()
            .map(|o| format!("{o:02x}"))
            .collect::<Vec<_>>()
            .join(":");
        if !macs.contains(&canonical) {
            macs.push(canonical);
        }
        if macs.len() == MAX_WAKE_MACS {
            break;
        }
    }
    let lan_v4 = known_lan_v4
        .iter()
        .filter(|a| {
            a.parse::<std::net::Ipv4Addr>()
                .is_ok_and(|ip| ip.is_private())
        })
        .take(MAX_WAKE_LAN_V4)
        .cloned()
        .collect();
    let wake_for = crate::power::policy::WAKE_ACTIONS
        .iter()
        .filter(|a| asserted.wake_for.iter().any(|w| w == *a))
        .map(|a| (*a).to_owned())
        .collect();
    WakeTarget {
        macs,
        lan_v4,
        wake_for,
        model_ports: asserted.model_ports.as_deref().map(sanitize_model_ports),
    }
}

#[must_use]
pub fn sanitize_model_ports(asserted: &[u16]) -> Vec<u16> {
    let mut ports: Vec<u16> = Vec::new();
    for p in asserted.iter().copied().filter(|p| *p != 0) {
        if !ports.contains(&p) {
            ports.push(p);
        }
        if ports.len() == MAX_MODEL_PORTS {
            break;
        }
    }
    ports
}

pub fn record_model_ports(peer_id: &str, asserted: &[u16]) -> Result<()> {
    let json = serde_json::to_string(&sanitize_model_ports(asserted))?;
    db::pool::with_pooled_or_open(|conn| {
        db::settings::set(conn, &format!("{MODEL_PORTS_PREFIX}{peer_id}"), &json)
    })
}

/// Ports `peer_id` last announced it serves models on.
pub fn model_ports(peer_id: &str) -> Result<Vec<u16>> {
    let raw = db::pool::with_pooled_or_open(|conn| {
        db::settings::get(conn, &format!("{MODEL_PORTS_PREFIX}{peer_id}"))
    })?;
    Ok(raw
        .map(|s| serde_json::from_str(&s))
        .transpose()?
        .unwrap_or_default())
}

pub fn record_asleep(peer_id: &str, asserted: &WakeTarget) -> Result<()> {
    let since = utils::time::now().unix_seconds().to_string();
    db::pool::with_pooled_or_open(|conn| {
        let known_lan_v4: Vec<String> = db::host_addressing::list_peer_addresses(conn, peer_id)?
            .iter()
            .filter(|r| r.kind == crate::dialer::LAN_V4)
            .map(|r| r.value.clone())
            .collect();
        let wake = sanitize_wake(asserted, &known_lan_v4);
        let wake_json = serde_json::to_string(&wake)?;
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

#[must_use]
pub const fn asleep_expired(since_unix: i64, now_unix: i64) -> bool {
    now_unix.saturating_sub(since_unix) >= ASLEEP_TTL_SECS
}

/// Lift fences older than the TTL. Returns the members released.
pub fn expire_stale() -> Result<Vec<String>> {
    let rows =
        db::pool::with_pooled_or_open(|conn| db::settings::list_prefix(conn, ASLEEP_PREFIX))?;
    Ok(expire_rows(rows, utils::time::now().unix_seconds(), forget))
}

/// One fence that cannot be lifted must not keep the rest up.
fn expire_rows(
    rows: Vec<(String, String)>,
    now: i64,
    release: impl Fn(&str) -> Result<()>,
) -> Vec<String> {
    let mut released = Vec::new();
    for (key, since) in rows {
        let Some(peer_id) = key.strip_prefix(ASLEEP_PREFIX) else {
            continue;
        };
        if !since.parse().map_or(true, |s| asleep_expired(s, now)) {
            continue;
        }
        match release(peer_id) {
            Ok(()) => released.push(peer_id.to_owned()),
            Err(e) => tracing::warn!("[mesh] lift expired asleep fence for {peer_id}: {e:#}"),
        }
    }
    released
}

/// Drop the fence without the member's word that it is awake.
pub fn forget(peer_id: &str) -> Result<()> {
    record_awake(peer_id)
}

/// Re-fence peers that were asleep when this daemon last stopped.
pub fn restore() -> Result<usize> {
    for peer_id in expire_stale()? {
        tracing::info!("[mesh] system {peer_id} asleep past its TTL; no longer fenced");
    }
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

pub fn spawn_expiry() {
    drop(system::periodic::spawn(
        system::periodic::PeriodicSpec {
            name: "mesh.power.asleep.expire",
            initial_delay: EXPIRY_INTERVAL,
            interval: EXPIRY_INTERVAL,
        },
        system::periodic::boxed(|| async {
            for peer_id in tokio::task::spawn_blocking(expire_stale).await?? {
                tracing::info!("[mesh] system {peer_id} asleep past its TTL; no longer fenced");
            }
            Ok(())
        }),
    ));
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
    let _turn = ANNOUNCE.lock().await;
    if state == PowerState::Awake {
        lower_self_fence();
    }
    let results = send_announcement(state, wake).await;
    match state {
        PowerState::Asleep => {
            raise_self_fence();
            set_awake_owed(true);
        }
        PowerState::Awake if results.is_ok() => set_awake_owed(false),
        PowerState::Awake => {}
    }
    results
}

#[allow(clippy::disallowed_types)]
async fn send_announcement(state: PowerState, wake: WakeTarget) -> Result<Vec<AnnounceResult>> {
    let own = system::host_identity::try_machine_id().unwrap_or_default();
    let params = serde_json::to_value(PowerStateParams { state, wake })?;
    let peers = db::pool::with_pooled_or_open(|conn| {
        let mut out = Vec::new();
        for p in db::mesh::list_peers(conn)? {
            if p.departed_at.is_some() || p.peer_id == own {
                continue;
            }
            let targets = crate::dialer::dial_targets_for_peer(conn, &p.peer_id, &p.peer_addr)
                .unwrap_or_else(|_| vec![p.peer_addr.clone()]);
            out.push((p.peer_id, p.peer_port, targets));
        }
        Ok(out)
    })?;
    let sends = peers.into_iter().map(|(peer_id, port, targets)| {
        let params = params.clone();
        async move {
            let send = crate::dialer::try_targets_tracked(Some(&peer_id), &targets, |t| {
                let params = params.clone();
                async move {
                    crate::cli::call_mesh_method_pub(&t, port, MESH_POWER_STATE_METHOD, params)
                        .await
                }
            });
            let error = match tokio::time::timeout(ANNOUNCE_TIMEOUT, send).await {
                Ok(Ok(_)) => None,
                Ok(Err(e)) => Some(format!("{e:#}")),
                Err(_) => Some("timed out".to_owned()),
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

    #[test]
    fn an_expired_fence_still_owes_the_mesh_an_awake() {
        with_db(|| {
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            assert!(!awake_owed());
            rt.block_on(announce(PowerState::Asleep, WakeTarget::default()))
                .unwrap();
            with_self_fence(|f| {
                *f = Some(SelfFence {
                    set_at_unix: 0,
                    suspend_drift_ms: 0,
                });
            });
            assert!(!self_fenced());
            assert!(awake_owed());
            rt.block_on(announce(PowerState::Awake, WakeTarget::default()))
                .unwrap();
            assert!(!awake_owed());
        });
    }

    const DIAL_PATH_LIMIT: Duration = Duration::from_secs(10);

    async fn within_dial_limit<T>(
        f: impl Future<Output = T>,
    ) -> Result<T, tokio::time::error::Elapsed> {
        tokio::time::timeout(DIAL_PATH_LIMIT, f).await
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
                macs: vec!["AA-BB-CC-DD-EE-01".into()],
                lan_v4: vec!["10.0.0.9".into()],
                wake_for: vec!["model".into(), "bitcoin".into()],
                model_ports: Some(vec![11434]),
            };
            record_asleep(&peer, &wake).unwrap();
            record_awake(&peer).unwrap();
            assert_eq!(
                wake_target(&peer).unwrap(),
                Some(WakeTarget {
                    macs: vec!["aa:bb:cc:dd:ee:01".into()],
                    lan_v4: Vec::new(),
                    wake_for: vec!["model".into()],
                    model_ports: Some(vec![11434]),
                })
            );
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
            let targets = vec!["10.0.0.5".to_owned()];
            let dialed = std::sync::atomic::AtomicU32::new(0);
            let dial = || {
                crate::dialer::try_targets_tracked(Some(&peer), &targets, |_| async {
                    dialed.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    Ok(())
                })
            };
            rt.block_on(within_dial_limit(async {
                announce(PowerState::Asleep, WakeTarget::default())
                    .await
                    .unwrap();
                let refused = dial().await.unwrap_err();
                assert!(refused.downcast_ref::<SelfAsleep>().is_some());
                announce(PowerState::Awake, WakeTarget::default())
                    .await
                    .unwrap();
                dial().await.unwrap();
            }))
            .unwrap();
            assert_eq!(dialed.load(std::sync::atomic::Ordering::SeqCst), 1);
        });
    }

    #[test]
    fn an_oversized_mac_list_is_capped_and_deduplicated() {
        let macs = (0..100u8)
            .map(|i| format!("aa:bb:cc:dd:ee:{:02x}", i / 2 + 1))
            .collect();
        let wake = sanitize_wake(
            &WakeTarget {
                macs,
                ..WakeTarget::default()
            },
            &[],
        );
        assert_eq!(wake.macs.len(), MAX_WAKE_MACS);
        assert_eq!(wake.macs[0], "aa:bb:cc:dd:ee:01");
        assert_eq!(wake.macs[1], "aa:bb:cc:dd:ee:02");
    }

    #[test]
    fn malicious_wake_targets_are_dropped() {
        let asserted = WakeTarget {
            macs: vec![
                "ff:ff:ff:ff:ff:ff".into(),
                "00:00:00:00:00:00".into(),
                "aa:bb:cc:dd:ee:ff:00".into(),
                "<script>".into(),
                "aa:bb:cc:dd:ee:01".into(),
            ],
            lan_v4: vec!["8.8.8.8".into(), "10.0.7.7".into()],
            ..WakeTarget::default()
        };
        let known = vec![
            "203.0.113.7".to_owned(),
            "10.0.0.9".to_owned(),
            "not an ip".to_owned(),
        ];
        let wake = sanitize_wake(&asserted, &known);
        assert_eq!(wake.macs, ["aa:bb:cc:dd:ee:01"]);
        assert_eq!(wake.lan_v4, ["10.0.0.9"]);
    }

    #[test]
    fn known_lan_addresses_are_capped() {
        let known: Vec<String> = (1..=20).map(|i| format!("10.0.{i}.9")).collect();
        let wake = sanitize_wake(&WakeTarget::default(), &known);
        assert_eq!(wake.lan_v4.len(), MAX_WAKE_LAN_V4);
    }

    #[test]
    fn the_fence_expires_after_its_ttl() {
        assert!(!asleep_expired(1_000, 1_000 + ASLEEP_TTL_SECS - 1));
        assert!(asleep_expired(1_000, 1_000 + ASLEEP_TTL_SECS));
        with_db(|| {
            let fresh = id();
            let stale = id();
            record_asleep(&fresh, &WakeTarget::default()).unwrap();
            record_asleep(&stale, &WakeTarget::default()).unwrap();
            backdate_asleep(&stale, ASLEEP_TTL_SECS + 1);
            assert_eq!(expire_stale().unwrap(), std::slice::from_ref(&stale));
            assert!(!utils::reachability::is_asleep(&stale));
            assert!(utils::reachability::is_asleep(&fresh));
        });
    }

    #[test]
    fn forget_lifts_the_fence() {
        with_db(|| {
            let peer = id();
            record_asleep(&peer, &WakeTarget::default()).unwrap();
            forget(&peer).unwrap();
            refuse_if_asleep(&peer).unwrap();
            assert_eq!(asleep_since(&peer).unwrap(), None);
        });
    }

    #[test]
    fn the_self_fence_lifts_after_its_ttl() {
        let f = SelfFence {
            set_at_unix: 1_000,
            suspend_drift_ms: 50,
        };
        assert!(fence_holds(f, 1_000 + SELF_FENCE_TTL_SECS - 1, 50));
        assert!(!fence_holds(f, 1_000 + SELF_FENCE_TTL_SECS, 50));
    }

    #[test]
    fn the_self_fence_lifts_on_resume() {
        let f = SelfFence {
            set_at_unix: 1_000,
            suspend_drift_ms: 50,
        };
        assert!(fence_holds(f, 1_001, 900));
        assert!(!fence_holds(f, 1_001, 50 + 30 * 60 * 1000));
    }

    #[test]
    fn an_expired_self_fence_is_lowered_when_read() {
        let expired = SelfFence {
            set_at_unix: utils::time::now().unix_seconds() - SELF_FENCE_TTL_SECS - 1,
            suspend_drift_ms: suspend_drift_ms(),
        };
        with_self_fence(|f| *f = Some(expired));
        assert!(!self_fenced());
        assert_eq!(with_self_fence(|f| *f), None);
        raise_self_fence();
        assert!(self_fenced());
        lower_self_fence();
        assert!(!self_fenced());
    }

    #[test]
    fn a_later_awake_wins_over_an_earlier_asleep() {
        with_db(|| {
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            rt.block_on(within_dial_limit(async {
                let asleep = announce(PowerState::Asleep, WakeTarget::default());
                let awake = announce(PowerState::Awake, WakeTarget::default());
                let (a, b) = tokio::join!(asleep, awake);
                a.unwrap();
                b.unwrap();
            }))
            .unwrap();
            assert!(!self_fenced());
        });
    }

    #[test]
    fn one_failed_expiry_does_not_stop_the_rest() {
        let row = |id: &str, since: i64| (format!("{ASLEEP_PREFIX}{id}"), since.to_string());
        let now = 10 * ASLEEP_TTL_SECS;
        let rows = vec![
            row("a", 0),
            row("broken", 0),
            row("c", 0),
            row("fresh", now),
        ];
        let released = expire_rows(rows, now, |id| {
            anyhow::ensure!(id != "broken", "db locked");
            Ok(())
        });
        assert_eq!(released, ["a", "c"]);
    }
}
