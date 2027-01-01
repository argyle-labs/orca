use std::collections::BTreeMap;
use std::sync::{LazyLock, Mutex};
use std::time::Duration;

use anyhow::Result;
use contract::CallerIdentity;
use contract::resource::Method;
use futures::StreamExt;
use futures::channel::mpsc;
use plugin_toolkit::tool_registry::federation::federated;

use super::link::{FederatedIdentity, Link, LinkState, TrustAnchor};
use super::registry;
use super::scope::{GrantVerb, Grantable};
use super::unified::{CACHE, FederatedChange};
use super::wire::{self, FederationFrame};

pub const LEASE_SECS: i64 = 60;
pub const RENEW_EVERY: Duration = Duration::from_secs(20);
pub const LEASE_CHECK: Duration = Duration::from_secs(10);
pub const WATCH_BUFFER: usize = 256;
pub const WATCH_USER: &str = "watch";

type WatchLease = (String, Grantable);

static SERVING: LazyLock<Mutex<BTreeMap<WatchLease, i64>>> = LazyLock::new(Mutex::default);

pub fn apply(mesh: &str, change: FederatedChange) {
    if let Ok(mut cache) = CACHE.write() {
        cache.apply(mesh, change);
    }
}

pub fn forget(mesh: &str) {
    if let Ok(mut cache) = CACHE.write() {
        cache.forget(mesh);
    }
}

fn leased(lease: &WatchLease, now: i64) -> bool {
    SERVING
        .lock()
        .is_ok_and(|serving| serving.get(lease).is_some_and(|until| *until > now))
}

fn still_active(link_id: &str) -> bool {
    registry::read(|reg| {
        reg.get(link_id)
            .is_ok_and(|l| l.state() == LinkState::Active)
    })
    .unwrap_or(false)
}

pub fn serve(link: &Link, resource: Grantable) -> Result<()> {
    let who = FederatedIdentity {
        mesh_id: link.remote.mesh_id.clone(),
        user_id: WATCH_USER.to_owned(),
    };
    let caller = link.authorize(&who, resource.as_str(), Method::List)?;
    super::scope::ensure_watchable(&[super::scope::GrantScope {
        verb: GrantVerb::Read,
        resource,
    }])?;
    let lease = (link.id.clone(), resource);
    let now = utils::time::now_secs_since_epoch();
    let renewed = SERVING
        .lock()
        .map_err(|_| anyhow::anyhow!("federation leases are poisoned"))?
        .insert(lease.clone(), now + LEASE_SECS)
        .is_some_and(|until| until > now);
    if !renewed {
        tokio::spawn(serve_watch(lease, link.remote.clone(), caller));
    }
    Ok(())
}

async fn serve_watch(lease: WatchLease, to: TrustAnchor, caller: CallerIdentity) {
    let (link_id, resource) = lease.clone();
    let watch = federated(resource.as_str()).and_then(|r| r.watch);
    let (Some(watch), Some(base)) = (watch, crate::dispatcher::installed_ctx()) else {
        return;
    };
    let (tx, mut rx) = mpsc::channel(WATCH_BUFFER);
    let producer = tokio::spawn(watch((*base).clone().with_auth(caller), tx));
    while still_active(&link_id) && leased(&lease, utils::time::now_secs_since_epoch()) {
        match tokio::time::timeout(LEASE_CHECK, rx.next()).await {
            Ok(Some(change)) => {
                let frame = FederationFrame::Change {
                    link_id: link_id.clone(),
                    change: FederatedChange {
                        resource,
                        id: change.id,
                        op: change.op,
                        value: change.value,
                    },
                };
                if wire::send(&to, frame).await.is_err() {
                    break;
                }
            }
            Ok(None) => break,
            Err(_) => {}
        }
    }
    producer.abort();
    if let Ok(mut serving) = SERVING.lock() {
        serving.remove(&lease);
    }
}

#[must_use]
pub fn wanted(links: &[Link]) -> Vec<(TrustAnchor, FederationFrame)> {
    links
        .iter()
        .filter(|l| l.state() == LinkState::Active)
        .flat_map(|l| {
            l.received()
                .iter()
                .filter(|s| s.verb == GrantVerb::Read)
                .map(|s| {
                    (
                        l.remote.clone(),
                        FederationFrame::Watch {
                            link_id: l.id.clone(),
                            resource: s.resource,
                        },
                    )
                })
                .collect::<Vec<_>>()
        })
        .collect()
}

fn prune(links: &[Link]) {
    if let Ok(mut cache) = CACHE.write() {
        for link in links.iter().filter(|l| l.state() != LinkState::Active) {
            cache.forget(&link.remote.mesh_id);
        }
    }
}

pub async fn supervise() {
    loop {
        let links =
            registry::read(|reg| reg.links().cloned().collect::<Vec<_>>()).unwrap_or_default();
        prune(&links);
        for (to, frame) in wanted(&links) {
            if let Err(e) = wire::send(&to, frame).await {
                tracing::debug!(mesh = %to.mesh_id, error = %e, "federation watch renewal failed; retrying next round");
            }
        }
        tokio::time::sleep(RENEW_EVERY).await;
    }
}
