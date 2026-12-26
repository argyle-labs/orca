use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, LazyLock, Mutex, PoisonError};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

use crate::refusal::{refuse, refuse_unless};
use db::mesh as pdb;
use utils::json::JsonRpcValue;
use wire::jsonrpc::Request;

pub(crate) const MESH_SECRET_RESOLVE_METHOD: &str = "mesh/secret-resolve";

#[derive(Serialize, Deserialize)]
struct SecretResolveParams {
    name: String,
}

#[derive(Serialize, Deserialize)]
pub(crate) struct SecretResolveResult {
    value: Zeroizing<String>,
}

impl std::fmt::Debug for SecretResolveResult {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SecretResolveResult")
            .field("value", &"<redacted>")
            .finish()
    }
}

#[derive(Serialize)]
pub(crate) struct SecretResolveReply<'a> {
    pub(crate) jsonrpc: &'static str,
    pub(crate) id: &'a JsonRpcValue,
    pub(crate) result: SecretResolveResult,
}

const RESOLVES_PER_MEMBER: usize = 30;
const RESOLVES_PER_HOST: usize = 120;
const RESOLVE_WINDOW: Duration = Duration::from_mins(1);

struct ResolveBudget {
    per_member: usize,
    per_host: usize,
    window: Duration,
    host: VecDeque<Instant>,
    members: HashMap<String, VecDeque<Instant>>,
}

impl ResolveBudget {
    fn new(per_member: usize, per_host: usize, window: Duration) -> Self {
        Self {
            per_member,
            per_host,
            window,
            host: VecDeque::new(),
            members: HashMap::new(),
        }
    }

    fn admit(&mut self, member: &str, now: Instant) -> bool {
        let window = self.window;
        let expired = |at: &Instant| now.saturating_duration_since(*at) >= window;
        while self.host.front().is_some_and(expired) {
            self.host.pop_front();
        }
        self.members.retain(|_, seen| {
            while seen.front().is_some_and(expired) {
                seen.pop_front();
            }
            !seen.is_empty()
        });
        let seen = self.members.get(member).map_or(0, VecDeque::len);
        if seen >= self.per_member || self.host.len() >= self.per_host {
            return false;
        }
        self.host.push_back(now);
        self.members
            .entry(member.to_owned())
            .or_default()
            .push_back(now);
        true
    }
}

static RESOLVE_BUDGET: LazyLock<Mutex<ResolveBudget>> = LazyLock::new(|| {
    Mutex::new(ResolveBudget::new(
        RESOLVES_PER_MEMBER,
        RESOLVES_PER_HOST,
        RESOLVE_WINDOW,
    ))
});

struct MeshSecrets;

pub fn install() {
    contract::secrets_backend::install_mesh_source(Arc::new(MeshSecrets));
}

fn secure_members(conn: &rusqlite::Connection, own_id: &str) -> Result<Vec<String>> {
    Ok(pdb::registry_entries(conn)?
        .into_iter()
        .filter(|e| e.state == pdb::SECURE_GRANTED && e.member_id != own_id)
        .map(|e| e.member_id)
        .collect())
}

#[async_trait::async_trait]
impl contract::secrets_backend::MeshSecretSource for MeshSecrets {
    async fn resolve_owned(&self, name: &str) -> Result<utils::secret::Secret<String>> {
        let own_id = system::host_identity::machine_id();
        let candidates = db::pool::with_pooled_or_open(|conn| {
            let peers = pdb::list_peers(conn)?;
            let mut out = Vec::new();
            for id in secure_members(conn, own_id)? {
                if let Some(row) = peers.iter().find(|p| p.peer_id == id) {
                    let targets =
                        crate::dialer::dial_targets_for_peer(conn, &row.peer_id, &row.peer_addr)?;
                    out.push((id, targets));
                }
            }
            Ok(out)
        })?;
        let mut last_err = None;
        for (peer_id, targets) in candidates {
            let attempt = crate::dialer::try_targets_tracked(Some(&peer_id), &targets, |addr| {
                let params = SecretResolveParams {
                    name: name.to_owned(),
                };
                async move {
                    crate::call_typed::<_, SecretResolveResult>(
                        &addr,
                        MESH_SECRET_RESOLVE_METHOD,
                        Some(params),
                        Duration::from_secs(30),
                    )
                    .await
                }
            })
            .await;
            match attempt {
                Ok(mut r) => {
                    return Ok(utils::secret::Secret::new(std::mem::take(&mut *r.value)));
                }
                Err(e) => last_err = Some(e.context(format!("secure member {peer_id}"))),
            }
        }
        Err(last_err.unwrap_or_else(|| anyhow::anyhow!("no reachable secure member")))
            .with_context(|| format!("resolve secret '{name}' over the mesh"))
    }
}

pub(crate) async fn handle_secret_resolve(
    peer_cn: &str,
    request: Request,
) -> Result<SecretResolveResult> {
    let params: SecretResolveParams = match request.params {
        Some(v) => serde_json::from_value(v).context("parse mesh/secret-resolve params")?,
        None => refuse!("mesh/secret-resolve requires params"),
    };
    let name = params.name;
    let served = async {
        db::pool::with_pooled_or_open(|conn| {
            admit_secret_resolve(conn, &RESOLVE_BUDGET, peer_cn, &name, Instant::now())
        })?;
        auth::secrets::get_secret(&name).await
    }
    .await;
    match served {
        Ok((_, value)) => {
            tracing::info!(target: "audit", member = %peer_cn, secret = ?name, "mesh secret resolve served");
            Ok(SecretResolveResult {
                value: Zeroizing::new(value.into_exposed()),
            })
        }
        Err(e) => {
            tracing::warn!(target: "audit", member = %peer_cn, secret = ?name, error = %format!("{e:#}"), "mesh secret resolve refused");
            refuse!("mesh/secret-resolve refused")
        }
    }
}

fn admit_secret_resolve(
    conn: &rusqlite::Connection,
    budget: &Mutex<ResolveBudget>,
    peer_cn: &str,
    name: &str,
    now: Instant,
) -> Result<()> {
    refuse_unless!(
        pdb::is_active_member(conn, peer_cn)?,
        "mesh/secret-resolve refused: peer {peer_cn} is not a verified member of this mesh"
    );
    let admitted = budget
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .admit(peer_cn, now);
    if !admitted {
        tracing::warn!(target: "audit", member = %peer_cn, secret = ?name, "mesh secret resolve rate-limited");
        refuse!("mesh/secret-resolve refused: too many requests");
    }
    refuse_unless!(
        db::mesh::get_secure(conn)?,
        "mesh/secret-resolve refused: an insecure member never serves secret values"
    );
    refuse_unless!(
        secrets::member_may_resolve(conn, peer_cn, name)?,
        "mesh/secret-resolve refused: member {peer_cn} holds no grant on '{name}'"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use db::testing::test_conn;

    fn seed(conn: &rusqlite::Connection, peer: &str, secure: bool) {
        pdb::set_secure(conn, secure).unwrap();
        pdb::upsert_peer(
            conn,
            pdb::PeerEndpoint {
                peer_id: peer,
                hostname: "h",
                addr: "127.0.0.1",
                port: 1,
            },
            None,
            "",
        )
        .unwrap();
        secrets::upsert(conn, "app.token", "inline", "", None).unwrap();
    }

    fn roomy() -> Mutex<ResolveBudget> {
        Mutex::new(ResolveBudget::new(100, 100, Duration::from_mins(1)))
    }

    #[test]
    fn a_member_needs_a_grant_and_a_secure_responder() {
        let conn = test_conn().unwrap();
        let budget = roomy();
        let now = Instant::now();
        let peer = utils::id::new();
        seed(&conn, &peer, true);
        assert!(admit_secret_resolve(&conn, &budget, &peer, "app.token", now).is_err());
        secrets::grant(&conn, &secrets::member_holder(&peer), "app.token", "t").unwrap();
        admit_secret_resolve(&conn, &budget, &peer, "app.token", now).unwrap();
        assert!(admit_secret_resolve(&conn, &budget, &utils::id::new(), "app.token", now).is_err());
        pdb::set_secure(&conn, false).unwrap();
        assert!(admit_secret_resolve(&conn, &budget, &peer, "app.token", now).is_err());
    }

    #[test]
    fn a_non_member_never_spends_the_resolve_budget() {
        let conn = test_conn().unwrap();
        let budget = Mutex::new(ResolveBudget::new(1, 1, Duration::from_mins(1)));
        let now = Instant::now();
        let peer = utils::id::new();
        seed(&conn, &peer, true);
        secrets::grant(&conn, &secrets::member_holder(&peer), "app.token", "t").unwrap();
        for _ in 0..5 {
            assert!(
                admit_secret_resolve(&conn, &budget, &utils::id::new(), "app.token", now).is_err()
            );
        }
        admit_secret_resolve(&conn, &budget, &peer, "app.token", now)
            .expect("the member's budget is untouched");
    }

    #[test]
    fn the_resolve_window_slides_so_a_boundary_burst_is_refused() {
        let mut budget = ResolveBudget::new(2, 100, Duration::from_mins(1));
        let start = Instant::now();
        assert!(budget.admit("a", start));
        assert!(budget.admit("a", start + Duration::from_secs(50)));
        assert!(!budget.admit("a", start + Duration::from_secs(55)));
        assert!(budget.admit("b", start), "budgets are per member");
        let after_first = start + Duration::from_secs(61);
        assert!(budget.admit("a", after_first), "the first request aged out");
        assert!(
            !budget.admit("a", after_first),
            "the request at 50s is still inside the window"
        );
    }

    #[test]
    fn many_members_together_hit_the_host_ceiling() {
        let mut budget = ResolveBudget::new(5, 3, Duration::from_mins(1));
        let now = Instant::now();
        assert!(budget.admit("a", now));
        assert!(budget.admit("b", now));
        assert!(budget.admit("c", now));
        assert!(
            !budget.admit("d", now),
            "a fresh member is still over the host ceiling"
        );
        assert!(budget.admit("d", now + Duration::from_mins(1)));
    }

    #[test]
    fn the_resolve_reply_round_trips_through_zeroizing_buffers() {
        let id = JsonRpcValue::from(7);
        let frame = utils::secret::to_zeroizing_json(&SecretResolveReply {
            jsonrpc: "2.0",
            id: &id,
            result: SecretResolveResult {
                value: Zeroizing::new("hunter2".into()),
            },
        })
        .unwrap();
        let parsed: crate::TypedResponse<SecretResolveResult> =
            serde_json::from_slice(&frame).unwrap();
        assert_eq!(parsed.result.unwrap().value.as_str(), "hunter2");
    }

    #[test]
    fn the_resolved_value_never_debug_prints() {
        let r = SecretResolveResult {
            value: Zeroizing::new("hunter2".into()),
        };
        assert!(!format!("{r:?}").contains("hunter2"));
    }
}
