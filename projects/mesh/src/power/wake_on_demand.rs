use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use anyhow::Result;
use futures::FutureExt;
use futures::future::{BoxFuture, Shared};

use super::keep_awake::{LEASE_TTL, LeaseParams, MESH_KEEP_AWAKE_METHOD};
use crate::power_state::{self, PeerAsleep, WakeTarget};

const AWAKE_POLL: Duration = Duration::from_secs(1);
const LEASE_CALL_TIMEOUT: Duration = Duration::from_secs(5);

/// How this member reaches another: the magic packet, the keep-awake lease
/// call, and the address work is sent to.
pub trait MemberLink: Send + Sync + 'static {
    fn send_wake(&self, peer_id: &str, target: &WakeTarget) -> Result<()>;
    fn keep_awake<'a>(&'a self, peer_id: &'a str, params: LeaseParams)
    -> BoxFuture<'a, Result<()>>;
    fn address(&self, peer_id: &str) -> Result<String>;
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WakeError {
    NotSent { peer_id: String, reason: String },
    TimedOut { peer_id: String, waited_secs: u64 },
}

impl std::fmt::Display for WakeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotSent { peer_id, reason } => {
                write!(f, "could not send the wake for system {peer_id}: {reason}")
            }
            Self::TimedOut {
                peer_id,
                waited_secs,
            } => write!(
                f,
                "system {peer_id} did not say it was awake within {waited_secs}s of being woken"
            ),
        }
    }
}

impl std::error::Error for WakeError {}

type WakeFuture = Shared<BoxFuture<'static, Result<(), WakeError>>>;

struct InFlight {
    id: u64,
    wake: WakeFuture,
    waiters: usize,
}

fn in_flight() -> &'static Mutex<HashMap<String, InFlight>> {
    static IN_FLIGHT: OnceLock<Mutex<HashMap<String, InFlight>>> = OnceLock::new();
    IN_FLIGHT.get_or_init(|| Mutex::new(HashMap::new()))
}

static NEXT_WAKE: AtomicU64 = AtomicU64::new(1);

/// Counts one waiter on a wake; the last to finish or be cancelled clears it,
/// so a later request starts a fresh wake.
struct Waiter {
    peer_id: String,
    id: u64,
}

impl Drop for Waiter {
    fn drop(&mut self) {
        let mut map = in_flight()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(entry) = map.get_mut(&self.peer_id)
            && entry.id == self.id
        {
            entry.waiters -= 1;
            if entry.waiters == 0 {
                map.remove(&self.peer_id);
            }
        }
    }
}

/// Return once `peer_id` is awake. A sleeping member that did not opt in to
/// `action` is refused with [`PeerAsleep`], exactly as any dial to it is.
pub async fn ensure_awake(
    link: Arc<dyn MemberLink>,
    peer_id: &str,
    action: &str,
    wait: Duration,
) -> Result<()> {
    if !utils::reachability::is_asleep(peer_id) {
        return Ok(());
    }
    let Some(target) =
        power_state::wake_target(peer_id)?.filter(|t| t.wake_for.iter().any(|a| a == action))
    else {
        return Err(PeerAsleep {
            peer_id: peer_id.to_owned(),
        }
        .into());
    };
    let (waiter, wake) = {
        let mut map = in_flight()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let entry = map.entry(peer_id.to_owned()).or_insert_with(|| InFlight {
            id: NEXT_WAKE.fetch_add(1, Ordering::Relaxed),
            wake: wake_once(link, peer_id.to_owned(), target, wait)
                .boxed()
                .shared(),
            waiters: 0,
        });
        entry.waiters += 1;
        let waiter = Waiter {
            peer_id: peer_id.to_owned(),
            id: entry.id,
        };
        let wake = entry.wake.clone();
        drop(map);
        (waiter, wake)
    };
    let outcome = wake.await;
    drop(waiter);
    outcome.map_err(Into::into)
}

async fn wake_once(
    link: Arc<dyn MemberLink>,
    peer_id: String,
    target: WakeTarget,
    wait: Duration,
) -> Result<(), WakeError> {
    link.send_wake(&peer_id, &target)
        .map_err(|e| WakeError::NotSent {
            peer_id: peer_id.clone(),
            reason: format!("{e:#}"),
        })?;
    tracing::info!("[power] woke system {peer_id} for work; waiting up to {wait:?}");
    let deadline = tokio::time::Instant::now() + wait;
    while utils::reachability::is_asleep(&peer_id) {
        let now = tokio::time::Instant::now();
        if now >= deadline {
            return Err(WakeError::TimedOut {
                peer_id,
                waited_secs: wait.as_secs(),
            });
        }
        tokio::time::sleep(AWAKE_POLL.min(deadline - now)).await;
    }
    Ok(())
}

/// A lease keeping a member awake, renewed until dropped and then released.
#[must_use = "the member may sleep as soon as the lease drops"]
pub struct RemoteKeepAwake {
    link: Arc<dyn MemberLink>,
    peer_id: String,
    lease: String,
    renew: tokio::task::JoinHandle<()>,
}

impl std::fmt::Debug for RemoteKeepAwake {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RemoteKeepAwake")
            .field("peer_id", &self.peer_id)
            .field("lease", &self.lease)
            .finish_non_exhaustive()
    }
}

impl RemoteKeepAwake {
    pub async fn take(link: Arc<dyn MemberLink>, peer_id: &str, what: &str) -> Self {
        let params = LeaseParams {
            lease: uuid::Uuid::now_v7().to_string(),
            what: what.to_owned(),
            release: false,
        };
        send_lease(link.as_ref(), peer_id, params.clone()).await;
        let renew = tokio::spawn({
            let link = Arc::clone(&link);
            let peer_id = peer_id.to_owned();
            let params = params.clone();
            async move {
                loop {
                    tokio::time::sleep(LEASE_TTL / 3).await;
                    send_lease(link.as_ref(), &peer_id, params.clone()).await;
                }
            }
        });
        Self {
            link,
            peer_id: peer_id.to_owned(),
            lease: params.lease,
            renew,
        }
    }
}

impl Drop for RemoteKeepAwake {
    fn drop(&mut self) {
        self.renew.abort();
        let Ok(rt) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let link = Arc::clone(&self.link);
        let peer_id = std::mem::take(&mut self.peer_id);
        let params = LeaseParams {
            lease: std::mem::take(&mut self.lease),
            what: String::new(),
            release: true,
        };
        rt.spawn(async move { send_lease(link.as_ref(), &peer_id, params).await });
    }
}

/// A member too old to know the lease still serves the work; it just may
/// sleep on its own idle timer, so a failed lease call only warns.
async fn send_lease(link: &dyn MemberLink, peer_id: &str, params: LeaseParams) {
    match tokio::time::timeout(LEASE_CALL_TIMEOUT, link.keep_awake(peer_id, params)).await {
        Ok(Ok(())) => {}
        Ok(Err(e)) => tracing::warn!("[power] keep-awake lease on {peer_id}: {e:#}"),
        Err(_) => tracing::warn!("[power] keep-awake lease on {peer_id}: timed out"),
    }
}

/// An endpoint on a member, awake and held awake while this value lives.
#[derive(Debug)]
pub struct MemberWork {
    pub base_url: String,
    _lease: RemoteKeepAwake,
}

#[derive(Debug, Clone, Copy)]
pub struct WorkRequest<'a> {
    pub peer_id: &'a str,
    pub port: u16,
    pub path: &'a str,
    pub action: &'a str,
    pub wait: Duration,
}

pub async fn open(link: Arc<dyn MemberLink>, request: WorkRequest<'_>) -> Result<MemberWork> {
    let WorkRequest {
        peer_id,
        port,
        path,
        action,
        wait,
    } = request;
    anyhow::ensure!(
        power_state::model_ports(peer_id)?.contains(&port),
        "system {peer_id} does not serve models on port {port}; it lists its ports with system.power.config.upsert --model-ports"
    );
    ensure_awake(Arc::clone(&link), peer_id, action, wait).await?;
    power_state::refuse_if_asleep(peer_id)?;
    let host = link.address(peer_id)?;
    let lease = RemoteKeepAwake::take(link, peer_id, action).await;
    Ok(MemberWork {
        base_url: base_url(&host, port, path),
        _lease: lease,
    })
}

fn base_url(host: &str, port: u16, path: &str) -> String {
    let host = if host.contains(':') {
        format!("[{host}]")
    } else {
        host.to_owned()
    };
    match path.trim_matches('/') {
        "" => format!("http://{host}:{port}"),
        p => format!("http://{host}:{port}/{p}"),
    }
}

/// Reaches members over this host's LAN and the mesh listener.
#[derive(Debug, Clone, Copy)]
pub struct MeshLink;

impl MeshLink {
    fn peer(peer_id: &str) -> Result<(u16, Vec<String>)> {
        db::pool::with_pooled_or_open(|conn| {
            let row = db::mesh::list_peers(conn)?
                .into_iter()
                .find(|p| p.peer_id == peer_id && p.departed_at.is_none())
                .ok_or_else(|| anyhow::anyhow!("no system with id {peer_id} in this mesh"))?;
            let targets = crate::dialer::dial_targets_for_peer(conn, &row.peer_id, &row.peer_addr)?;
            Ok((row.peer_port, targets))
        })
    }
}

impl MemberLink for MeshLink {
    fn send_wake(&self, _peer_id: &str, target: &WakeTarget) -> Result<()> {
        super::magic_packet::send_wake(
            target,
            &super::magic_packet::local_nets(),
            &super::magic_packet::UdpBroadcast,
        )
        .map(drop)
    }

    fn keep_awake<'a>(
        &'a self,
        peer_id: &'a str,
        params: LeaseParams,
    ) -> BoxFuture<'a, Result<()>> {
        async move {
            let (port, targets) = Self::peer(peer_id)?;
            let params = serde_json::to_value(params)?;
            crate::dialer::try_targets_tracked(Some(peer_id), &targets, |t| {
                let params = params.clone();
                async move {
                    crate::cli::call_mesh_method_pub(&t, port, MESH_KEEP_AWAKE_METHOD, params).await
                }
            })
            .await
            .map(drop)
        }
        .boxed()
    }

    fn address(&self, peer_id: &str) -> Result<String> {
        let targets = Self::peer(peer_id)?.1;
        private_address(crate::route_health::last_reached(peer_id), targets)
            .ok_or_else(|| anyhow::anyhow!("no private LAN address is known for system {peer_id}"))
    }
}

/// Model traffic leaves this host only for a member's RFC 1918 or ULA address,
/// preferring the one the mesh itself last reached it on over those it claims.
fn private_address(reached: Option<String>, targets: Vec<String>) -> Option<String> {
    reached.into_iter().chain(targets).find(|t| is_private(t))
}

fn is_private(addr: &str) -> bool {
    match addr.parse::<std::net::IpAddr>() {
        Ok(std::net::IpAddr::V4(v4)) => v4.is_private(),
        Ok(std::net::IpAddr::V6(v6)) => v6.is_unique_local(),
        Err(_) => false,
    }
}

/// Open a model server on a member, waking it if its policy allows `model`
/// work, for as long as the result lives.
pub async fn open_model_server(peer_id: &str, port: u16, path: &str) -> Result<MemberWork> {
    let wait = super::policy::resolve()?.config.wake_wait();
    let request = WorkRequest {
        peer_id,
        port,
        path,
        action: super::policy::WAKE_FOR_MODEL,
        wait,
    };
    open(Arc::new(MeshLink), request).await
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use super::super::idle::{Decision, Inputs, decide};
    use super::super::keep_awake;
    use super::*;

    const WAIT: Duration = Duration::from_secs(90);

    #[derive(Default)]
    struct FakeLink {
        wakes: Mutex<u32>,
        leases: Mutex<Vec<LeaseParams>>,
        /// Leases are applied as the target would apply them.
        caller_id: String,
    }

    impl MemberLink for FakeLink {
        fn send_wake(&self, _peer_id: &str, _target: &WakeTarget) -> Result<()> {
            *self.wakes.lock().unwrap() += 1;
            Ok(())
        }
        fn keep_awake<'a>(
            &'a self,
            _peer_id: &'a str,
            params: LeaseParams,
        ) -> BoxFuture<'a, Result<()>> {
            self.leases.lock().unwrap().push(params.clone());
            let applied = keep_awake::apply_lease(&self.caller_id, &params, &["model".into()]);
            async move { applied }.boxed()
        }
        fn address(&self, _peer_id: &str) -> Result<String> {
            Ok("10.0.0.9".into())
        }
    }

    fn link() -> Arc<FakeLink> {
        Arc::new(FakeLink {
            caller_id: uuid::Uuid::now_v7().to_string(),
            ..FakeLink::default()
        })
    }

    fn asleep_member(wake_for: &[&str]) -> String {
        let peer = uuid::Uuid::now_v7().to_string();
        power_state::record_model_ports(&peer, &[11434]).unwrap();
        power_state::record_asleep(
            &peer,
            &WakeTarget {
                macs: vec!["aa:bb:cc:dd:ee:01".into()],
                wake_for: wake_for.iter().map(|a| (*a).to_owned()).collect(),
                ..WakeTarget::default()
            },
        )
        .unwrap();
        peer
    }

    fn wakes_after(peer: &str, after: Duration) {
        let peer = peer.to_owned();
        tokio::spawn(async move {
            tokio::time::sleep(after).await;
            let _was_asleep = utils::reachability::mark_awake(&peer, Instant::now());
        });
    }

    fn run<T>(f: impl Future<Output = T>) -> T {
        let dir = tempfile::tempdir().unwrap();
        db::with_thread_db_path(&dir.path().join("wake.db"), || {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .start_paused(true)
                .build()
                .unwrap()
                .block_on(f)
        })
    }

    fn open_model(link: &Arc<FakeLink>, peer: &str) -> BoxFuture<'static, Result<MemberWork>> {
        let link: Arc<dyn MemberLink> = Arc::<FakeLink>::clone(link);
        let peer = peer.to_owned();
        async move {
            open(
                link,
                WorkRequest {
                    peer_id: &peer,
                    port: 11434,
                    path: "/",
                    action: "model",
                    wait: WAIT,
                },
            )
            .await
        }
        .boxed()
    }

    #[test]
    fn an_opted_in_sleeping_member_is_woken_then_dispatched_to() {
        run(async {
            let link = link();
            let peer = asleep_member(&["model"]);
            wakes_after(&peer, Duration::from_secs(20));
            let work = open_model(&link, &peer).await.unwrap();
            assert_eq!(work.base_url, "http://10.0.0.9:11434");
            assert_eq!(*link.wakes.lock().unwrap(), 1);
            assert!(!utils::reachability::is_asleep(&peer));
        });
    }

    #[test]
    fn a_member_not_opted_in_is_refused_and_never_woken() {
        run(async {
            let link = link();
            let peer = asleep_member(&[]);
            let err = open_model(&link, &peer).await.err().unwrap();
            assert!(power_state::is_asleep_error(&err), "{err:#}");
            assert_eq!(*link.wakes.lock().unwrap(), 0);
            assert!(link.leases.lock().unwrap().is_empty());
        });
    }

    #[test]
    fn a_member_that_never_wakes_times_out_with_a_typed_error() {
        run(async {
            let link = link();
            let peer = asleep_member(&["model"]);
            let err = open_model(&link, &peer).await.err().unwrap();
            assert_eq!(
                err.downcast_ref::<WakeError>(),
                Some(&WakeError::TimedOut {
                    peer_id: peer.clone(),
                    waited_secs: 90
                })
            );
            assert!(link.leases.lock().unwrap().is_empty());
        });
    }

    #[test]
    fn concurrent_work_shares_one_wake() {
        run(async {
            let link = link();
            let peer = asleep_member(&["model"]);
            wakes_after(&peer, Duration::from_secs(30));
            let (a, b, c) = tokio::join!(
                open_model(&link, &peer),
                open_model(&link, &peer),
                open_model(&link, &peer)
            );
            assert!(a.is_ok() && b.is_ok() && c.is_ok());
            assert_eq!(*link.wakes.lock().unwrap(), 1);
        });
    }

    #[test]
    fn a_cancelled_lone_waiter_clears_its_wake() {
        run(async {
            let link = link();
            let peer = asleep_member(&["model"]);
            let first = tokio::spawn(open_model(&link, &peer));
            tokio::time::sleep(Duration::from_secs(5)).await;
            assert!(in_flight().lock().unwrap().contains_key(&peer));
            first.abort();
            assert!(first.await.err().is_some_and(|e| e.is_cancelled()));
            assert!(!in_flight().lock().unwrap().contains_key(&peer));
            wakes_after(&peer, Duration::from_secs(5));
            assert!(open_model(&link, &peer).await.is_ok());
            assert_eq!(*link.wakes.lock().unwrap(), 2);
        });
    }

    #[test]
    fn the_member_is_held_awake_for_the_whole_request_then_idles_to_sleep() {
        run(async {
            let link = link();
            let peer = asleep_member(&["model"]);
            let label = format!("model for {}", link.caller_id);
            wakes_after(&peer, Duration::from_secs(5));
            let work = open_model(&link, &peer).await.unwrap();

            tokio::time::sleep(LEASE_TTL * 3).await;
            assert!(keep_awake::work().contains(&label));
            let leases = link.leases.lock().unwrap().clone();
            assert!(leases.len() >= 7, "renewed: {leases:?}");
            assert!(leases.iter().all(|l| !l.release));

            drop(work);
            tokio::time::sleep(Duration::from_secs(1)).await;
            assert!(link.leases.lock().unwrap().last().unwrap().release);
            assert!(!keep_awake::work().contains(&label));

            let idle_since = std::time::SystemTime::now();
            let after = |secs| Inputs {
                sleep_after_idle: Some(Duration::from_mins(10)),
                work: &[],
                user_idle_since: Some(idle_since),
                orca_active_unix: keep_awake::last_activity_unix(),
                awake_since_unix: 0,
                now: idle_since + Duration::from_secs(secs),
            };
            assert!(matches!(decide(&after(60)), Decision::Stay(_)));
            assert_eq!(decide(&after(601)), Decision::Sleep);
        });
    }

    #[test]
    fn a_port_the_member_did_not_announce_is_refused() {
        run(async {
            let link = link();
            let peer = asleep_member(&["model"]);
            let link_dyn: Arc<dyn MemberLink> = Arc::<FakeLink>::clone(&link);
            let err = open(
                link_dyn,
                WorkRequest {
                    peer_id: &peer,
                    port: 22,
                    path: "",
                    action: "model",
                    wait: WAIT,
                },
            )
            .await
            .err()
            .unwrap();
            assert!(err.to_string().contains("port 22"), "{err:#}");
            assert_eq!(*link.wakes.lock().unwrap(), 0);
        });
    }

    #[test]
    fn announced_model_ports_are_recorded_and_sanitized() {
        run(async {
            let peer = uuid::Uuid::now_v7().to_string();
            power_state::apply_announcement(
                &peer,
                &power_state::PowerStateParams {
                    state: power_state::PowerState::Awake,
                    wake: WakeTarget {
                        model_ports: Some(vec![0, 11434, 11434, 1234]),
                        ..WakeTarget::default()
                    },
                },
            )
            .unwrap();
            assert_eq!(power_state::model_ports(&peer).unwrap(), [11434, 1234]);
        });
    }

    #[test]
    fn an_announcement_without_model_ports_keeps_the_recorded_ones() {
        run(async {
            let peer = uuid::Uuid::now_v7().to_string();
            power_state::record_model_ports(&peer, &[11434]).unwrap();
            power_state::apply_announcement(
                &peer,
                &power_state::PowerStateParams {
                    state: power_state::PowerState::Awake,
                    wake: WakeTarget::default(),
                },
            )
            .unwrap();
            assert_eq!(power_state::model_ports(&peer).unwrap(), [11434]);
            let params: power_state::PowerStateParams =
                serde_json::from_str(r#"{"state":"awake","wake":{"modelPorts":[]}}"#).unwrap();
            power_state::apply_announcement(&peer, &params).unwrap();
            assert!(power_state::model_ports(&peer).unwrap().is_empty());
        });
    }

    #[test]
    fn only_a_private_address_is_used() {
        let t = |v: &[&str]| v.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
        assert_eq!(
            private_address(
                None,
                t(&["node-15.example.com", "198.51.100.7", "10.0.0.9"])
            ),
            Some("10.0.0.9".into())
        );
        assert_eq!(
            private_address(None, t(&["fd00::9"])),
            Some("fd00::9".into())
        );
        assert_eq!(
            private_address(None, t(&["100.64.0.9", "2001:db8::1", "host.lan"])),
            None
        );
    }

    #[test]
    fn the_address_the_mesh_reached_wins_over_claimed_ones() {
        let t = |v: &[&str]| v.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
        assert_eq!(
            private_address(Some("10.0.0.7".into()), t(&["10.0.0.9"])),
            Some("10.0.0.7".into())
        );
        assert_eq!(
            private_address(Some("198.51.100.7".into()), t(&["10.0.0.9"])),
            Some("10.0.0.9".into())
        );
    }

    #[test]
    fn base_urls_bracket_v6_and_keep_a_path() {
        assert_eq!(base_url("fd00::9", 1234, ""), "http://[fd00::9]:1234");
        assert_eq!(
            base_url("node-15.lan", 80, "/ollama/"),
            "http://node-15.lan:80/ollama"
        );
    }
}
