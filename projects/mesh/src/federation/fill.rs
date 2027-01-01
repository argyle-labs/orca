use std::collections::BTreeMap;
use std::sync::{LazyLock, Mutex};
use std::time::Duration;

use anyhow::Result;
use contract::CallerIdentity;
use contract::resource::{ChangeOp, Method};
use plugin_toolkit::tool_registry::federation::federated;
use serde_json::Value;

use super::link::{FederatedIdentity, Link, LinkState, TrustAnchor};
use super::registry;
use super::scope::{GrantVerb, Grantable};
use super::unified::{CACHE, MAX_ROWS_PER_MESH};
use super::wire::{self, Frame};

pub const LEASE_SECS: i64 = 60;
pub const RENEW_EVERY: Duration = Duration::from_secs(20);
pub const REFRESH_EVERY: Duration = Duration::from_secs(5);
pub const WATCH_USER: &str = "watch";

type Lease = (String, Grantable);

static SERVING: LazyLock<Mutex<BTreeMap<Lease, i64>>> = LazyLock::new(Mutex::default);

pub type Changed = (String, ChangeOp, Option<Value>);

#[must_use]
pub fn diff(
    seen: &mut BTreeMap<String, String>,
    rows: Vec<(String, Value)>,
    reset: bool,
) -> Vec<Changed> {
    let mut out = Vec::new();
    if reset {
        seen.clear();
        out.push((String::new(), ChangeOp::Resync, None));
    }
    let mut present = BTreeMap::new();
    for (id, value) in rows.into_iter().take(MAX_ROWS_PER_MESH) {
        let text = value.to_string();
        if seen.get(&id) != Some(&text) {
            seen.insert(id.clone(), text);
            out.push((id.clone(), ChangeOp::Upsert, Some(value)));
        }
        present.insert(id, ());
    }
    let gone: Vec<String> = seen
        .keys()
        .filter(|id| !present.contains_key(*id))
        .cloned()
        .collect();
    for id in gone {
        seen.remove(&id);
        out.push((id, ChangeOp::Delete, None));
    }
    out
}

pub fn apply(mesh: &str, resource: Grantable, id: &str, op: ChangeOp, value: Option<Value>) {
    if let Ok(mut cache) = CACHE.write() {
        cache.apply(mesh, resource, id, op, value);
    }
}

pub fn forget(mesh: &str) {
    if let Ok(mut cache) = CACHE.write() {
        cache.forget(mesh);
    }
}

fn leased(lease: &Lease, now: i64) -> bool {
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

async fn serve_watch(lease: Lease, to: TrustAnchor, caller: CallerIdentity) {
    let (link_id, resource) = lease.clone();
    let (Some(source), Some(base)) = (
        federated(resource.as_str()),
        crate::dispatcher::installed_ctx(),
    ) else {
        return;
    };
    let ctx = (*base).clone().with_auth(caller);
    let mut seen = BTreeMap::new();
    let mut reset = true;
    while leased(&lease, utils::time::now_secs_since_epoch()) && still_active(&link_id) {
        if let Ok(rows) = (source.snapshot)(&ctx).await {
            for (id, op, value) in diff(&mut seen, rows, reset) {
                let frame = Frame::Change {
                    link_id: link_id.clone(),
                    resource,
                    id,
                    op,
                    value,
                };
                reset = wire::send(&to, frame).await.is_err();
                if reset {
                    break;
                }
            }
        }
        tokio::time::sleep(REFRESH_EVERY).await;
    }
    if let Ok(mut serving) = SERVING.lock() {
        serving.remove(&lease);
    }
}

#[must_use]
pub fn wanted(links: &[Link]) -> Vec<(TrustAnchor, Frame)> {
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
                        Frame::Watch {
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
