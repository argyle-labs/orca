use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

use crate::refusal::{refuse, refuse_unless};
use db::mesh as pdb;
use utils::jsonrpc::Request;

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
        db::pool::with_pooled_or_open(|conn| admit_secret_resolve(conn, peer_cn, &name))?;
        auth::secrets::get_secret(&name).await
    }
    .await;
    match served {
        Ok((_, value)) => {
            tracing::info!(target: "audit", member = %peer_cn, secret = %name, "mesh secret resolve served");
            Ok(SecretResolveResult {
                value: Zeroizing::new(value.expose_secret().clone()),
            })
        }
        Err(e) => {
            tracing::warn!(target: "audit", member = %peer_cn, secret = %name, error = %format!("{e:#}"), "mesh secret resolve refused");
            refuse!("mesh/secret-resolve refused")
        }
    }
}

fn admit_secret_resolve(conn: &rusqlite::Connection, peer_cn: &str, name: &str) -> Result<()> {
    refuse_unless!(
        pdb::is_active_member(conn, peer_cn)?,
        "mesh/secret-resolve refused: peer {peer_cn} is not a verified member of this mesh"
    );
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

    #[test]
    fn a_member_needs_a_grant_and_a_secure_responder() {
        let conn = test_conn().unwrap();
        let peer = utils::id::new();
        seed(&conn, &peer, true);
        assert!(admit_secret_resolve(&conn, &peer, "app.token").is_err());
        secrets::grant(&conn, &secrets::member_holder(&peer), "app.token", "t").unwrap();
        admit_secret_resolve(&conn, &peer, "app.token").unwrap();
        assert!(admit_secret_resolve(&conn, &utils::id::new(), "app.token").is_err());
        pdb::set_secure(&conn, false).unwrap();
        assert!(admit_secret_resolve(&conn, &peer, "app.token").is_err());
    }

    #[test]
    fn the_resolved_value_never_debug_prints() {
        let r = SecretResolveResult {
            value: Zeroizing::new("hunter2".into()),
        };
        assert!(!format!("{r:?}").contains("hunter2"));
    }
}
