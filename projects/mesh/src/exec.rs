use crate::{
    MeshAcceptOutput, MeshCertStatusOutput, MeshDiscoveryRowDto, MeshExecDispatch,
    MeshJoinTokenOutput, MeshLeaveOutput, MeshOfferOutput, MeshPeerDto, MeshPendingOfferDto,
    MeshPingOutput, Route, Routes,
};
use anyhow::{Context, Result};
use db::ports::mesh_port;
use std::time::Instant;
use system::update_state::read_channel_marker;

use crate::cli::dial_bootstrap_pub;
use crate::pki_dir;
use crate::scheduler::{OFFER_TTL_SECS, mint_pairing_code, push_offer};
use db::mesh as pdb;

pub async fn list_enriched() -> Result<Vec<MeshPeerDto>> {
    list_enriched_impl().await
}

fn reject_legacy_peer_cn(cert_pem: &str, role: &str) -> Result<()> {
    let summary =
        pki::cert_summary(cert_pem).with_context(|| format!("parse received {role} cert"))?;
    anyhow::ensure!(
        !summary.cn.starts_with("peer."),
        "stale peer issued legacy `peer.<id>` {role} CN ({}); refusing to install — upgrade the inviting peer to rc.16+ and retry",
        summary.cn
    );
    Ok(())
}

#[derive::orca_struct(serialize_only, no_schema, verbatim, no_clone, no_debug)]
pub(crate) struct ConfirmBody<'a> {
    pub(crate) code: &'a str,
    pub(crate) joiner_hostname: &'a str,
    pub(crate) csr_client_pem: &'a str,
    pub(crate) csr_server_pem: &'a str,
    pub(crate) joiner_display_name: &'a str,
}

#[derive::orca_struct(deserialize_only, no_schema, verbatim, no_clone, no_debug)]
pub(crate) struct JoinConfirmResponse {
    pub(crate) client_cert_pem: String,
    pub(crate) server_cert_pem: String,
    pub(crate) ca_cert_pem: String,
    pub(crate) inviter_peer_id: String,
    pub(crate) mesh_id: String,
}

pub(crate) struct LeafKeys {
    pub(crate) client: zeroize::Zeroizing<String>,
    pub(crate) server: zeroize::Zeroizing<String>,
}

pub(crate) async fn join_offer(
    offer: &pdb::PendingOffer,
    code: &str,
) -> Result<(JoinConfirmResponse, String)> {
    let pki_d = pki_dir();
    std::fs::create_dir_all(pki::mesh_dir(&pki_d))?;
    let ca_pem = offer
        .mesh_ca_cert_pem
        .as_deref()
        .context("offer has no mesh CA cert")?;
    pki::install_joined_mesh_ca(&pki_d, ca_pem)?;
    crate::clear_mesh_connections();

    let peer_cn = system::host_identity::machine_id().to_owned();
    let display_name = system::host_identity::display_hostname().to_owned();
    let (csr_client_pem, client_key_pem) = pki::build_peer_csr(&peer_cn, pki::PeerRole::Client)?;
    let (csr_server_pem, server_key_pem) = pki::build_peer_csr(&peer_cn, pki::PeerRole::Server)?;

    let signing = pki::load_or_init_bootstrap_key(&pki_d)?;
    let body = ConfirmBody {
        code,
        joiner_hostname: &peer_cn,
        csr_client_pem: &csr_client_pem,
        csr_server_pem: &csr_server_pem,
        joiner_display_name: &display_name,
    };
    let env = pki::sign_envelope(&signing, &body)?;
    let (r, dialed_addr) = confirm_join(offer, &env).await?;

    reject_legacy_peer_cn(&r.server_cert_pem, "server")?;
    reject_legacy_peer_cn(&r.client_cert_pem, "client")?;
    let keys = LeafKeys {
        client: client_key_pem,
        server: server_key_pem,
    };
    install_joined_leaves(&pki_d, &r, &keys)?;
    record_joined_inviter(&pki_d, offer, &r, &dialed_addr)?;
    Ok((r, dialed_addr))
}

pub async fn accept(code: &str) -> Result<MeshAcceptOutput> {
    let offer = db::pool::with_pooled_or_open(|conn| {
        pdb::find_pending_offer_by_code(conn, code)?
            .context("no pending offer matches that code (mistyped, expired, or already used?)")
    })?;
    let (r, dialed_addr) = join_offer(&offer, code).await?;

    Ok(MeshAcceptOutput {
        mesh_id: r.mesh_id,
        inviter_peer_id: r.inviter_peer_id,
        inviter_hostname: offer.peer_hostname,
        inviter_addr: dialed_addr,
        inviter_port: offer.peer_port,
        secure: false,
    })
}

pub(crate) async fn confirm_join(
    offer: &pdb::PendingOffer,
    env: &pki::SignedEnvelope,
) -> Result<(JoinConfirmResponse, String)> {
    let params = serde_json::to_value(env)?;
    let candidates: Vec<String> = if offer.candidate_addrs.is_empty() {
        vec![offer.peer_addr.clone()]
    } else {
        offer.candidate_addrs.clone()
    };
    let mut last_err: Option<anyhow::Error> = None;
    for addr in &candidates {
        match dial_bootstrap_pub(
            addr,
            offer.peer_port,
            &offer.peer_pubkey_fp,
            "mesh/join-confirm",
            params.clone(),
        )
        .await
        {
            Ok(v) => return Ok((serde_json::from_value(v)?, addr.clone())),
            Err(e) => last_err = Some(e),
        }
    }
    Err(last_err
        .unwrap_or_else(|| anyhow::anyhow!("no candidate addresses to dial"))
        .context(format!(
            "mesh/join-confirm over bootstrap channel failed (tried {} address(es): {})",
            candidates.len(),
            candidates.join(", ")
        )))
}

pub(crate) fn install_joined_leaves(
    pki_d: &std::path::Path,
    r: &JoinConfirmResponse,
    keys: &LeafKeys,
) -> Result<()> {
    std::fs::create_dir_all(pki::mesh_dir(pki_d).join("server"))?;
    std::fs::create_dir_all(pki::mesh_dir(pki_d).join("client"))?;
    std::fs::write(pki::mesh_server_cert_path(pki_d), &r.server_cert_pem)?;
    std::fs::write(pki::mesh_server_key_path(pki_d), &keys.server)?;
    std::fs::write(pki::mesh_client_cert_path(pki_d), &r.client_cert_pem)?;
    std::fs::write(pki::mesh_client_key_path(pki_d), &keys.client)?;
    Ok(())
}

fn record_joined_inviter(
    pki_d: &std::path::Path,
    offer: &pdb::PendingOffer,
    r: &JoinConfirmResponse,
    dialed_addr: &str,
) -> Result<()> {
    db::pool::with_pooled_or_open(|conn| {
        pdb::set_secure(conn, false)?;
        pki::remove_mesh_ca_keys(pki_d)?;
        pdb::set_mesh_id(conn, &r.mesh_id)?;
        pdb::upsert_peer(
            conn,
            pdb::PeerEndpoint {
                peer_id: &r.inviter_peer_id,
                hostname: &offer.peer_hostname,
                addr: dialed_addr,
                port: offer.peer_port,
            },
            Some(&offer.peer_pubkey_fp),
            &r.ca_cert_pem,
        )?;
        if let Err(e) = pdb::clear_forget_tombstone(conn, &r.inviter_peer_id) {
            tracing::warn!(
                "[mesh] accept: clear forget-tombstone for inviter {} failed: {e:#}",
                r.inviter_peer_id
            );
        }
        pdb::cleanup_unknown_stub_at(conn, &offer.peer_addr)?;
        pdb::delete_pending_offer(conn, &offer.offer_id)?;
        Ok(())
    })
}

fn dial_targets(conn: &rusqlite::Connection, peer: &pdb::PeerRow) -> Vec<String> {
    crate::dialer::dial_targets_for_peer(conn, &peer.peer_id, &peer.peer_addr)
        .unwrap_or_else(|_| vec![peer.peer_addr.clone()])
}

pub(crate) fn forget_peer_locally(peer_id: &str) -> Result<u32> {
    let (targets, removed) = db::pool::with_pooled_or_open(|conn| {
        let targets = pdb::list_peers(conn)?
            .iter()
            .find(|p| p.peer_id == peer_id)
            .map(|p| dial_targets(conn, p))
            .unwrap_or_default();
        Ok((targets, pdb::forget_peer(conn, peer_id)?))
    })?;
    crate::peer_info::remove(peer_id);
    crate::evict_mesh_peer(peer_id, &targets);
    Ok(removed)
}

#[expect(
    clippy::disallowed_types,
    reason = "JSON-RPC params and results are untyped at the wire boundary"
)]
async fn notify_targets(
    peer_id: &str,
    targets: &[String],
    port: u16,
    method: &str,
    params: serde_json::Value,
) -> Result<serde_json::Value> {
    crate::dialer::try_targets_tracked(Some(peer_id), targets, |t| {
        let method = method.to_owned();
        let params = params.clone();
        async move { crate::cli::call_mesh_method_pub(&t, port, &method, params).await }
    })
    .await
}

pub async fn ping(peer_id: &str) -> MeshPingOutput {
    let resolved = db::pool::with_pooled_or_open(|conn| {
        let Some(peer) = pdb::list_peers(conn)
            .ok()
            .and_then(|ps| ps.into_iter().find(|p| p.peer_id == peer_id))
        else {
            return Ok(None);
        };
        let targets = crate::dialer::dial_targets_for_peer(conn, peer_id, &peer.peer_addr)
            .unwrap_or_else(|_| vec![peer.peer_addr.clone()]);
        Ok(Some(targets))
    });
    let targets = match resolved {
        Ok(Some(targets)) => targets,
        Ok(None) => {
            return MeshPingOutput {
                ok: false,
                latency_ms: 0,
                error: Some(format!("no such peer: {peer_id}")),
                peer_id: None,
                hostname: None,
                version: None,
            };
        }
        Err(e) => {
            return MeshPingOutput {
                ok: false,
                latency_ms: 0,
                error: Some(e.to_string()),
                peer_id: None,
                hostname: None,
                version: None,
            };
        }
    };
    let start = Instant::now();
    match crate::dialer::try_targets_tracked(Some(peer_id), &targets, |t| async move {
        crate::ping(&t).await
    })
    .await
    {
        Ok(r) => MeshPingOutput {
            ok: true,
            latency_ms: u32::try_from(start.elapsed().as_millis()).unwrap_or(u32::MAX),
            error: None,
            peer_id: Some(r.peer_id),
            hostname: Some(r.hostname),
            version: Some(r.version),
        },
        Err(e) => MeshPingOutput {
            ok: false,
            latency_ms: u32::try_from(start.elapsed().as_millis()).unwrap_or(u32::MAX),
            error: Some(e.to_string()),
            peer_id: None,
            hostname: None,
            version: None,
        },
    }
}

#[derive(Debug)]
pub struct DiscoveryReadError(anyhow::Error);

impl std::fmt::Display for DiscoveryReadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "read the discovered mesh candidates: {:#}", self.0)
    }
}

impl std::error::Error for DiscoveryReadError {}

pub fn discover() -> std::result::Result<Vec<MeshDiscoveryRowDto>, DiscoveryReadError> {
    let rows =
        db::pool::with_read_pooled_or_open(pdb::list_discovery).map_err(DiscoveryReadError)?;
    Ok(rows
        .into_iter()
        .map(|r| MeshDiscoveryRowDto {
            pubkey_fp: r.pubkey_fp,
            candidate_id: r.candidate_id.parse().ok(),
            peer_id: r.peer_id,
            hostname: r.hostname,
            addr: r.addr,
            port: r.port,
            discovery_state: r.state,
            can_invite: r.can_invite,
            first_seen_at: r.first_seen_at,
            last_seen_at: r.last_seen_at,
        })
        .collect())
}

pub fn pending() -> Result<Vec<MeshPendingOfferDto>> {
    let rows = db::pool::with_read_pooled_or_open(|conn| pdb::list_pending_offers(conn, "in"))?;
    let now = utils::time::now_secs_since_epoch();
    Ok(rows
        .into_iter()
        .map(|r| MeshPendingOfferDto {
            offer_id: r.offer_id,
            direction: r.direction,
            peer_pubkey_fp: r.peer_pubkey_fp,
            peer_hostname: r.peer_hostname,
            peer_addr: r.peer_addr,
            peer_port: r.peer_port,
            inviter_peer_id: r.inviter_peer_id,
            mesh_id: r.mesh_id,
            expires_at: r.expires_at,
            ttl_secs: (r.expires_at - now).max(0),
            created_at: r.created_at,
        })
        .collect())
}

pub async fn offer(
    addr: &str,
    port: Option<u16>,
    pubkey_fp: Option<&str>,
) -> Result<MeshOfferOutput> {
    let port = port.unwrap_or_else(mesh_port);

    let (d, mesh_id, code, offer_id, now) = db::pool::with_pooled_or_open(|conn| {
        let discovery = pdb::list_discovery(conn)?;
        let mut matches: Vec<_> = discovery
            .into_iter()
            .filter(|r| {
                pubkey_fp.map_or_else(
                    || r.addr == addr || format!("{}:{}", r.addr, r.port) == addr,
                    |fp| r.pubkey_fp == fp,
                )
            })
            .collect();
        if matches.len() > 1 {
            anyhow::bail!(
                "{addr} matches {} discovered candidates; pass --id to pick one",
                matches.len()
            );
        }
        let d = matches.pop().with_context(|| {
            format!("{addr} not found in mesh_discovery — is the joiner visible via mDNS?")
        })?;

        let replaced = pdb::delete_outbound_offers_by_fp(conn, &d.pubkey_fp)?;
        if replaced > 0 {
            tracing::info!(addr = %d.addr, replaced, "replaced stale outbound offer(s)");
        }

        let mesh_id = crate::discovery::mesh_id_for_invite(conn, &pki_dir())?;
        let code = mint_pairing_code();
        let code_hash = pdb::hash_code(&code);
        let offer_id = utils::id::new();
        let now = utils::time::now_secs_since_epoch();
        pdb::insert_pending_offer(
            conn,
            pdb::NewPendingOffer {
                offer_id: &offer_id,
                direction: "out",
                peer_pubkey_fp: &d.pubkey_fp,
                peer_hostname: &d.hostname,
                peer_addr: &d.addr,
                peer_port: port,
                code_hash: &code_hash,
                mesh_ca_cert_pem: None,
                inviter_peer_id: None,
                mesh_id: None,
                ttl_secs: OFFER_TTL_SECS,
                code_plain: None,
                candidate_addrs: &[],
            },
        )?;
        Ok((d, mesh_id, code, offer_id, now))
    })?;

    push_offer(&d.addr, port, &d.pubkey_fp, &code, &mesh_id).await?;

    Ok(MeshOfferOutput {
        code,
        joiner_hostname: d.hostname,
        joiner_addr: d.addr,
        joiner_port: port,
        joiner_pubkey_fp: d.pubkey_fp,
        offer_id,
        expires_at: now + OFFER_TTL_SECS,
    })
}

pub fn cancel_offer(addr: &str, pubkey_fp: Option<&str>) -> Result<u32> {
    db::pool::with_pooled_or_open(|conn| {
        if let Some(fp) = pubkey_fp {
            return pdb::delete_outbound_offers_by_fp(conn, fp);
        }
        let fps: std::collections::BTreeSet<String> = pdb::list_pending_offers(conn, "out")?
            .into_iter()
            .filter(|o| o.peer_addr == addr)
            .map(|o| o.peer_pubkey_fp)
            .collect();
        if fps.len() > 1 {
            anyhow::bail!(
                "{addr} matches {} pending offers; pass --id to pick one",
                fps.len()
            );
        }
        pdb::delete_outbound_offers_by_addr(conn, addr)
    })
}

pub async fn join(
    inviter_addr: &str,
    port: Option<u16>,
    pubkey_fp: Option<&str>,
    token: &str,
) -> Result<MeshAcceptOutput> {
    crate::cli::mesh_join_core(inviter_addr, port, pubkey_fp, token).await
}

pub fn issue_join_token() -> Result<MeshJoinTokenOutput> {
    use rand::Rng;
    if !pki::has_mesh_ca_key(&pki_dir()) {
        anyhow::bail!("this host holds no mesh CA key and cannot admit joiners");
    }
    let ca_pem =
        std::fs::read_to_string(pki::mesh_ca_cert_path(&pki_dir())).context("read mesh CA cert")?;
    let ca_pin = pki::mesh_ca_pin(&ca_pem)?;
    let mut buf = [0u8; 32];
    rand::rng().fill_bytes(&mut buf);
    let secret = utils::hash::hex_encode(&buf);
    let expires_at = db::pool::with_pooled_or_open(|conn| {
        pdb::insert_join_token(conn, &secret, OFFER_TTL_SECS)
    })?;
    Ok(MeshJoinTokenOutput {
        token: format!("{secret}.{ca_pin}"),
        expires_at,
    })
}

pub async fn leave_peer(peer_id: &str) -> Result<MeshLeaveOutput> {
    let (peer, targets) = db::pool::with_pooled_or_open(|conn| {
        let peer = pdb::list_peers(conn)?
            .into_iter()
            .find(|p| p.peer_id == peer_id)
            .with_context(|| format!("no such peer: {peer_id}"))?;
        let targets = dial_targets(conn, &peer);
        Ok((peer, targets))
    })?;

    let notify_result = match notify_targets(
        peer_id,
        &targets,
        peer.peer_port,
        "mesh/peer-removed",
        serde_json::json!({}),
    )
    .await
    {
        Ok(_) => "notified".to_owned(),
        Err(e) => format!("warn: {e:#}"),
    };

    let rows_removed = db::pool::with_pooled_or_open(|conn| {
        let removed = conn.execute("DELETE FROM mesh_peers WHERE peer_id = ?", [peer_id])?;
        if let Err(e) = pdb::write_forget_tombstone(conn, peer_id) {
            tracing::warn!("[mesh] kick tombstone for {peer_id} failed: {e:#}");
        }
        pdb::rescan_legacy_ids(conn);
        Ok(u32::try_from(removed).unwrap_or(u32::MAX))
    })?;
    crate::evict_mesh_peer(peer_id, &targets);

    Ok(MeshLeaveOutput {
        peer_id: peer_id.to_owned(),
        notify_result,
        rows_removed,
    })
}

#[expect(
    clippy::disallowed_types,
    reason = "relays free-form tool args to a peer's mesh/exec"
)]
pub async fn exec(
    peer: &str,
    tool: &str,
    args: serde_json::Value,
    origin: crate::CallOrigin,
    correlation_id: Option<String>,
) -> Result<MeshExecDispatch> {
    let route = crate::ExecRoute {
        origin,
        correlation_id,
        attach_ca_proof: true,
    };
    exec_with(peer, tool, args, route).await
}

#[expect(
    clippy::disallowed_types,
    reason = "relays free-form tool args to a peer's mesh/exec"
)]
pub async fn exec_with(
    peer: &str,
    tool: &str,
    args: serde_json::Value,
    route: crate::ExecRoute,
) -> Result<MeshExecDispatch> {
    route.origin.signed_caller(tool)?;
    let is_local = matches!(peer.to_ascii_lowercase().as_str(), "local" | "localhost");

    let (targets, peer_id): (Vec<String>, Option<String>) = if is_local {
        (vec!["127.0.0.1".to_owned()], None)
    } else {
        db::pool::with_pooled_or_open(|conn| {
            let peers = pdb::list_peers(conn)?;
            let row = resolve_peer_row(&peers, peer)?;
            let peer_id = row.peer_id.clone();
            let targets = dial_targets(conn, row);
            Ok((targets, Some(peer_id)))
        })?
    };

    if let Some(pid) = peer_id.as_deref() {
        crate::wire_compat::check(pid, peer, &targets, tool, &args).await?;
    }

    let r = crate::dialer::try_targets_tracked(peer_id.as_deref(), &targets, |addr| {
        let tool = tool.to_owned();
        let args = args.clone();
        let route = route.clone();
        async move { crate::exec_as_with(&addr, &tool, args, route).await }
    })
    .await?;
    Ok(MeshExecDispatch {
        peer: peer.to_owned(),
        tool: r.tool,
        result: r.result,
    })
}

pub fn recover(peer_id: &str) -> Result<crate::MeshRecoverOutput> {
    let cleared = db::pool::with_pooled_or_open(|conn| pdb::unmark_peer_departed(conn, peer_id))?;
    Ok(crate::MeshRecoverOutput {
        peer_id: peer_id.to_owned(),
        cleared,
    })
}

pub fn unpin(peer_id: &str) -> Result<crate::MeshUnpinOutput> {
    let cleared = db::pool::with_pooled_or_open(|conn| pdb::unpin_peer_identity(conn, peer_id))?;
    crate::evict_mesh_peer(peer_id, &[]);
    Ok(crate::MeshUnpinOutput {
        id: peer_id.to_owned(),
        cleared,
    })
}

pub async fn forget(peer_id: &str) -> Result<crate::MeshForgetOutput> {
    let plans: Vec<(String, u16, Vec<String>)> = db::pool::with_pooled_or_open(|conn| {
        let members = pdb::list_peers(conn)?;
        Ok(members
            .iter()
            .filter(|m| m.peer_id != peer_id && m.departed_at.is_none())
            .map(|m| (m.peer_id.clone(), m.peer_port, dial_targets(conn, m)))
            .collect())
    })?;

    let mut notified = Vec::new();
    for (member_id, port, targets) in &plans {
        let result = match notify_targets(
            member_id,
            targets,
            *port,
            "mesh/peer-forget",
            serde_json::json!({ "peer_id": peer_id }),
        )
        .await
        {
            Ok(_) => "notified".to_owned(),
            Err(e) => format!("warn: {e:#}"),
        };
        notified.push(crate::MeshForgetNotice {
            peer_id: member_id.clone(),
            result,
        });
    }

    let rows_removed = forget_peer_locally(peer_id)?;

    Ok(crate::MeshForgetOutput {
        peer_id: peer_id.to_owned(),
        rows_removed,
        notified,
    })
}

pub async fn retire_superseded_identities() {
    let old_ids = system::host_identity::superseded_machine_ids();
    if old_ids.is_empty() {
        return;
    }
    tracing::info!(
        "[mesh] retiring {} superseded identity(ies) shed by this host",
        old_ids.len()
    );
    for old in old_ids {
        match forget(&old).await {
            Ok(out) => {
                tracing::info!(
                    "[mesh] retired superseded identity {old}: {} local row(s) removed, {} peer(s) notified",
                    out.rows_removed,
                    out.notified.len()
                );
                system::host_identity::mark_identity_retired(&old);
            }
            Err(e) => tracing::warn!(
                "[mesh] retire of superseded identity {old} failed (retry next boot): {e:#}"
            ),
        }
    }
}

pub async fn leave_self() -> Result<crate::MeshLeaveSelfOutput> {
    let peers = db::pool::with_pooled_or_open(pdb::list_peers)?;
    let mut results = Vec::with_capacity(peers.len());
    for p in &peers {
        let r = leave_peer(&p.peer_id).await;
        results.push(crate::MeshLeaveSelfResult {
            peer_id: p.peer_id.clone(),
            notify_result: match &r {
                Ok(o) => o.notify_result.clone(),
                Err(e) => format!("error: {e:#}"),
            },
        });
    }
    Ok(crate::MeshLeaveSelfOutput {
        rows_removed: u32::try_from(results.len()).unwrap_or(u32::MAX),
        peers: results,
    })
}

pub fn status() -> Result<MeshCertStatusOutput> {
    let mut out = cert_status()?;
    out.secure = get_secure().unwrap_or(false);
    Ok(out)
}

pub fn cert_status() -> Result<MeshCertStatusOutput> {
    Ok(pki::mesh_cert_status(
        &pki_dir(),
        utils::build_info::version(),
    ))
}

pub fn get_secure() -> Result<bool> {
    db::pool::with_pooled_or_open(db::mesh::get_secure)
}

pub async fn set_secure(on: bool) -> Result<bool> {
    set_secure_at(&pki_dir(), on, another_ca_holder).await
}

pub(crate) fn ca_holder_message(binding: &str, nonce: &str) -> Vec<u8> {
    format!("orca-mesh-ca-holder:{binding}:{nonce}").into_bytes()
}

pub(crate) fn ca_holder_proof(pki: &std::path::Path, binding: &str, nonce: &str) -> Option<String> {
    if nonce.is_empty() || !pki::has_mesh_ca_key(pki) {
        return None;
    }
    pki::sign_with_mesh_ca(pki, &ca_holder_message(binding, nonce)).ok()
}

pub(crate) fn outbound_ca_proof(pki: &std::path::Path, nonce: &str) -> Option<String> {
    ca_holder_proof(pki, system::host_identity::machine_id(), nonce)
}

pub(crate) fn proves_ca_possession(
    pki: &std::path::Path,
    binding: &str,
    nonce: &str,
    proof: Option<&str>,
) -> bool {
    std::fs::read_to_string(pki::mesh_ca_cert_path(pki))
        .is_ok_and(|ca_pem| proves_ca_with(&ca_pem, binding, nonce, proof))
}

pub(crate) const CA_PUSH_TTL_SECS: i64 = 120;

pub(crate) type CaPushAuth = pki::BoundEnvelope;

pub(crate) struct CaPush<'a, T> {
    pub(crate) method: &'a str,
    pub(crate) receiver: &'a str,
    pub(crate) sender: &'a str,
    pub(crate) payload: &'a T,
}

impl<T> std::fmt::Debug for CaPush<'_, T> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CaPush")
            .field("method", &self.method)
            .field("receiver", &self.receiver)
            .field("sender", &self.sender)
            .field("payload", &"<redacted>")
            .finish()
    }
}

pub(crate) fn ca_push_auth<T: serde::Serialize>(
    ca_key_pem: &str,
    push: &CaPush<'_, T>,
    now: i64,
) -> Result<CaPushAuth> {
    let signing = pki::signing_key_from_pem(ca_key_pem)?;
    Ok(pki::BoundEnvelope::sign(
        &signing,
        pki::EnvelopeRoute {
            method: push.method,
            sender: push.sender,
            receiver: push.receiver,
        },
        &utils::id::new(),
        now + CA_PUSH_TTL_SECS,
        &utils::secret::to_zeroizing_json(push.payload)?,
    ))
}

pub(crate) fn verify_ca_push<'a, T: serde::Serialize>(
    pki: &std::path::Path,
    push: &CaPush<'_, T>,
    auth: Option<&'a CaPushAuth>,
    now: i64,
) -> Result<&'a CaPushAuth> {
    let CaPush {
        method,
        receiver,
        sender,
        payload,
    } = *push;
    let Some(auth) = auth else {
        anyhow::bail!("{method} refused: the push carries no CA-possession proof");
    };
    anyhow::ensure!(
        auth.expires_at > now
            && auth.expires_at - now <= CA_PUSH_TTL_SECS + pki::BOUND_ENVELOPE_SKEW_SECS,
        "{method} refused: the CA-possession proof is expired or not yet valid"
    );
    let ca_pem = std::fs::read_to_string(pki::mesh_ca_cert_path(pki))
        .context("read this host's mesh CA cert")?;
    auth.verify(
        &pki::mesh_ca_verifying_key(&ca_pem)?,
        pki::EnvelopeRoute {
            method,
            sender,
            receiver,
        },
        &utils::secret::to_zeroizing_json(payload)?,
        now,
    )
    .with_context(|| {
        format!(
            "{method} refused: the CA-possession proof did not verify against this host's mesh CA"
        )
    })?;
    Ok(auth)
}

async fn another_ca_holder() -> bool {
    let pki = pki_dir();
    let Ok(peers) = db::pool::with_pooled_or_open(pdb::list_peers) else {
        return false;
    };
    for p in peers.iter().filter(|p| p.departed_at.is_none()) {
        let nonce = utils::id::new();
        if let Ok(reply) = crate::cli::peer_ca_holder_reply(p, &nonce).await
            && reply_proves_ca_possession(&pki, &p.peer_id, &nonce, &reply)
        {
            return true;
        }
    }
    false
}

pub(crate) fn proves_ca_with(
    ca_cert_pem: &str,
    binding: &str,
    nonce: &str,
    proof: Option<&str>,
) -> bool {
    let Some(proof) = proof else {
        return false;
    };
    !nonce.is_empty()
        && pki::verify_mesh_ca_signature(ca_cert_pem, &ca_holder_message(binding, nonce), proof)
            .is_ok()
}

pub(crate) fn reply_proves_ca_possession(
    pki: &std::path::Path,
    peer_id: &str,
    nonce: &str,
    reply: &CaHolderReply,
) -> bool {
    proves_ca_possession(pki, peer_id, nonce, reply.proof.as_deref())
}

#[derive::orca_struct(deserialize_only, no_schema, default, verbatim, no_clone)]
pub(crate) struct CaHolderReply {
    #[serde(default)]
    pub(crate) proof: Option<String>,
}

pub(crate) async fn set_secure_at<F, Fut>(
    pki: &std::path::Path,
    on: bool,
    mut another_holder: F,
) -> Result<bool>
where
    F: FnMut() -> Fut,
    Fut: Future<Output = bool>,
{
    anyhow::ensure!(
        !on,
        "a member becomes secure only by accepting a CA-signed promotion grant"
    );
    if !pki::has_mesh_ca_key(pki) {
        db::pool::with_pooled_or_open(|conn| pdb::set_secure(conn, false))?;
        pki::remove_mesh_ca_keys(pki)?;
        return Ok(false);
    }
    let refused = || {
        anyhow::anyhow!(
            "demotion refused: this is the last secure member holding the mesh CA key; \
             promote another member first"
        )
    };
    if !another_holder().await {
        return Err(refused());
    }
    db::pool::with_pooled_or_open(|conn| pdb::set_secure(conn, false))?;
    if !another_holder().await {
        db::pool::with_pooled_or_open(|conn| pdb::set_secure(conn, true))?;
        return Err(refused());
    }
    pki::remove_mesh_ca_keys(pki)?;
    Ok(false)
}

const PURGE_RETRY_INITIAL: std::time::Duration = std::time::Duration::from_secs(30);
const PURGE_RETRY_MAX: std::time::Duration = std::time::Duration::from_hours(1);

fn next_purge_retry(delay: std::time::Duration) -> std::time::Duration {
    (delay * 2).min(PURGE_RETRY_MAX)
}

pub async fn purge_insecure_ca_keys() {
    let mut delay = PURGE_RETRY_INITIAL;
    while purge_insecure_ca_keys_once().await {
        tokio::time::sleep(delay).await;
        delay = next_purge_retry(delay);
    }
}

async fn purge_insecure_ca_keys_once() -> bool {
    let pki = pki_dir();
    let Ok(conn) = db::open_default() else {
        return true;
    };
    let own_id = system::host_identity::machine_id();
    if let Err(e) = crate::trust_registry::apply_own_revocation(&conn, &pki, own_id)
        .and_then(|_| crate::trust_registry::ensure_self_registered(&conn, &pki, own_id))
    {
        tracing::warn!("[mesh] secure registry: {e:#}");
    }
    if !crate::ca_keys_need_purge(&pki, &conn).unwrap_or(true) {
        return false;
    }
    let proved = another_ca_holder().await;
    if let Err(e) = crate::purge_ca_keys_if_insecure(&pki, &conn, proved) {
        tracing::warn!("[mesh] insecure CA key purge failed: {e:#}");
    }
    crate::ca_keys_need_purge(&pki, &conn).unwrap_or(true)
}

pub(crate) const PROMOTION_GRANT_TTL_SECS: i64 = 600;

pub(crate) const PROMOTION_CLOCK_SKEW_SECS: i64 = 30;

fn promotion_message(target: &str, g: &crate::PromotionGrant) -> Vec<u8> {
    format!(
        "orca-mesh-promote:{target}:{}:{}:{}",
        g.issued_at, g.expires_at, g.nonce
    )
    .into_bytes()
}

pub async fn promote(target: &str, origin: crate::CallOrigin) -> Result<bool> {
    let now = utils::time::now().unix_seconds();
    let secure = get_secure()?;
    db::pool::with_pooled_or_open(|conn| {
        let pki = pki_dir();
        crate::trust_registry::ensure_self_registered(
            conn,
            &pki,
            system::host_identity::machine_id(),
        )?;
        crate::trust_registry::ensure_grantable(conn, &pki, target)
    })?;
    let grant = issue_promotion_grant(
        &pki_dir(),
        secure,
        system::host_identity::machine_id(),
        target,
        now,
    )?;
    let dispatch = exec(
        target,
        "system.mesh.update",
        serde_json::json!({ "action": "settings", "secure": true, "grant": grant }),
        origin,
        None,
    )
    .await?;
    let out: crate::MeshSettingsOutput = serde_json::from_value(dispatch.result)?;
    if out.secure {
        db::pool::with_pooled_or_open(|conn| {
            crate::trust_registry::grant(conn, &pki_dir(), target)
        })?;
        if let Some(peer) = db::pool::with_pooled_or_open(pdb::list_peers)?
            .into_iter()
            .find(|p| p.peer_id == target)
            && let Err(e) = crate::cli::push_ca_key_to_promoted_member(&peer, &grant.nonce).await
        {
            tracing::warn!("CA-key replication to promoted member {target}: {e:#}");
        }
    }
    Ok(out.secure)
}

pub fn accept_promotion(
    relaying_peer: Option<&str>,
    grant: Option<&crate::PromotionGrant>,
) -> Result<bool> {
    let now = utils::time::now().unix_seconds();
    let grant = verify_promotion_grant(
        &pki_dir(),
        system::host_identity::machine_id(),
        relaying_peer,
        grant,
        now,
    )?;
    db::pool::with_pooled_or_open(|conn| {
        pdb::consume_promotion_grant(
            conn,
            pdb::NewPromotionGrant {
                issuer: relaying_peer.unwrap_or_default(),
                nonce: &grant.nonce,
                issued_at: grant.issued_at,
                expires_at: grant.expires_at,
            },
            now,
        )
    })?;
    Ok(true)
}

pub fn revoke_member(target: &str) -> Result<bool> {
    let pki = pki_dir();
    anyhow::ensure!(
        get_secure()? && pki::has_mesh_ca_key(&pki),
        "only a secure member holding the mesh CA key can demote another member"
    );
    anyhow::ensure!(
        target != system::host_identity::machine_id(),
        "demote this member without `id`"
    );
    db::pool::with_pooled_or_open(|conn| {
        crate::trust_registry::ensure_self_registered(
            conn,
            &pki,
            system::host_identity::machine_id(),
        )?;
        crate::trust_registry::revoke(conn, &pki, target)
    })?;
    Ok(false)
}

pub(crate) fn issue_promotion_grant(
    pki: &std::path::Path,
    issuer_secure: bool,
    own_id: &str,
    target: &str,
    now: i64,
) -> Result<crate::PromotionGrant> {
    if !issuer_secure || !pki::has_mesh_ca_key(pki) {
        return Err(promotion_refused("issuer not secure or lacks CA key"));
    }
    if target == own_id {
        return Err(promotion_refused("self-promotion"));
    }
    let mut grant = crate::PromotionGrant {
        signature: String::new(),
        issued_at: now,
        expires_at: now + PROMOTION_GRANT_TTL_SECS,
        nonce: utils::id::new(),
    };
    grant.signature = pki::sign_with_mesh_ca(pki, &promotion_message(target, &grant))?;
    Ok(grant)
}

pub(crate) fn promotion_refused(detail: &str) -> anyhow::Error {
    contract::OrcaError::forbidden(contract::refusal::deny("mesh.promote", detail)).into()
}

pub(crate) fn verify_promotion_grant<'a>(
    pki: &std::path::Path,
    own_id: &str,
    relaying_peer: Option<&str>,
    grant: Option<&'a crate::PromotionGrant>,
    now: i64,
) -> Result<&'a crate::PromotionGrant> {
    let Some(relaying_peer) = relaying_peer else {
        return Err(promotion_refused("not relayed by a secure member"));
    };
    if relaying_peer == own_id {
        return Err(promotion_refused("relayed by the member itself"));
    }
    let Some(grant) = grant else {
        return Err(promotion_refused("no promotion credential"));
    };
    if grant.issued_at > now + PROMOTION_CLOCK_SKEW_SECS
        || grant.expires_at <= now
        || grant.expires_at != grant.issued_at + PROMOTION_GRANT_TTL_SECS
        || grant.nonce.is_empty()
    {
        return Err(promotion_refused("expired or not yet valid"));
    }
    let ca_pem = std::fs::read_to_string(pki::mesh_ca_cert_path(pki))
        .map_err(|_| promotion_refused("no mesh CA cert on this member"))?;
    pki::verify_mesh_ca_signature(&ca_pem, &promotion_message(own_id, grant), &grant.signature)
        .map_err(|_| promotion_refused("signature not from the mesh CA"))?;
    Ok(grant)
}

fn local_peer_row() -> MeshPeerDto {
    let frontend = "embedded";
    let mode = utils::state::read().ok().flatten().map(|s| match s.mode {
        utils::state::DaemonMode::Daemon => "daemon".to_owned(),
        utils::state::DaemonMode::Parked => "parked".to_owned(),
        utils::state::DaemonMode::Dev => "dev".to_owned(),
    });
    let channel = read_channel_marker().map(|c| c.as_marker().to_owned());
    let pinned_to: Option<String> = None;
    let routes: Routes = db::pool::with_pooled_or_open(db::host_addressing::list_host_addressing)
        .ok()
        .unwrap_or_default()
        .iter()
        .map(Route::from)
        .map(crate::labeled)
        .collect();
    let addr = routes
        .iter()
        .find(|a| a.kind == "lan_v4")
        .or_else(|| routes.first())
        .map_or_else(|| "127.0.0.1".into(), |a| a.value.clone());
    MeshPeerDto {
        peer_id: system::host_identity::machine_id().to_owned(),
        hostname: system::host_identity::display_hostname().to_owned(),
        addr,
        port: mesh_port(),
        last_seen_at: utils::time::now().unix_seconds(),
        trust_wire: None,
        status: "active".into(),
        routes,
        local: true,
        reachable: Some(true),
        latency_ms: Some(0),
        probe_error: None,
        version: Some(utils::build_info::version().into()),
        target: Some(system::update::build_target().into()),
        frontend: Some(frontend.into()),
        mode,
        channel,
        pinned_to,
        update_latest: None,
        update_available: None,
        update_checked_secs: None,
        asleep: false,
        system: system::system_info::current()
            .map(|snap| system::system_info_types::TopologyFacts::from(&*snap)),
        pubkey_fp: pki::load_or_init_bootstrap_key(&pki_dir())
            .ok()
            .map(|k| pki::bootstrap_pubkey_fingerprint(&k.verifying_key())),
        plugin_tools: dispatch::peer_tools::local_plugin_tools(),
    }
}

#[must_use]
pub fn local_peer_id() -> String {
    system::host_identity::machine_id().to_owned()
}

pub async fn list_raw() -> Result<Vec<MeshPeerDto>> {
    let own_for_blocking = local_peer_id();
    let (mut members, saw_self) = read_db(move |conn| -> Result<(Vec<MeshPeerDto>, bool)> {
        let peers = db::mesh::list_peer_summaries(conn)?;
        let mut saw_self = false;
        let members = peers
            .into_iter()
            .map(|p| {
                let mut dto: MeshPeerDto = p.into();
                if dto.peer_id == own_for_blocking {
                    dto.local = true;
                    saw_self = true;
                }
                dto
            })
            .collect::<Vec<_>>();
        Ok((members, saw_self))
    })
    .await?;
    if !saw_self {
        members.insert(0, local_peer_row());
    }
    Ok(members)
}

#[derive(Clone, Debug)]
pub struct ListedRoster {
    pub generation: u64,
    pub at_unix: i64,
    pub legacy: bool,
    pub rows: Vec<MeshPeerDto>,
}

static LISTED: std::sync::RwLock<Option<std::sync::Arc<ListedRoster>>> =
    std::sync::RwLock::new(None);

const FIRST_FILL_BUDGET: std::time::Duration = std::time::Duration::from_secs(2);

static LISTED_REFRESH: utils::single_flight::SingleFlight =
    utils::single_flight::SingleFlight::new();

type RosterFill = futures::future::Shared<
    futures::future::BoxFuture<
        'static,
        Result<std::sync::Arc<ListedRoster>, std::sync::Arc<anyhow::Error>>,
    >,
>;

static FIRST_FILL: std::sync::Mutex<Option<RosterFill>> = std::sync::Mutex::new(None);

static INLINE_ROSTER_FILLS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

struct RefreshBackoff {
    backoff: utils::time::Backoff,
    retry_at: Option<Instant>,
}

const LISTED_REFRESH_BACKOFF: utils::time::Backoff = utils::time::Backoff::new(
    std::time::Duration::from_secs(1),
    std::time::Duration::from_secs(30),
);

static LISTED_BACKOFF: std::sync::Mutex<RefreshBackoff> = std::sync::Mutex::new(RefreshBackoff {
    backoff: LISTED_REFRESH_BACKOFF,
    retry_at: None,
});

fn listed_backoff() -> std::sync::MutexGuard<'static, RefreshBackoff> {
    LISTED_BACKOFF
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

impl RefreshBackoff {
    fn waiting(&self) -> bool {
        self.retry_at.is_some_and(|at| Instant::now() < at)
    }

    fn record(&mut self, refreshed: bool) {
        if refreshed {
            self.backoff.reset();
            self.retry_at = None;
        } else {
            self.retry_at = Some(Instant::now() + self.backoff.fail());
        }
    }
}

async fn read_db<R, F>(read: F) -> Result<R>
where
    R: Send + 'static,
    F: FnOnce(&rusqlite::Connection) -> Result<R> + Send + 'static,
{
    let scoped_path = db::db_path_override_snapshot();
    tokio::task::spawn_blocking(move || match scoped_path {
        Some(path) => db::with_thread_db_path(&path, || db::pool::Db::process().read(read)),
        None => db::pool::Db::process().read(read),
    })
    .await?
}

fn published_roster() -> Option<std::sync::Arc<ListedRoster>> {
    LISTED
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone()
}

impl ListedRoster {
    fn is_stale(&self) -> bool {
        self.generation != db::mesh::roster_generation()
    }
}

fn publish_listed_roster(roster: ListedRoster) -> std::sync::Arc<ListedRoster> {
    let roster = std::sync::Arc::new(roster);
    *LISTED
        .write()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(std::sync::Arc::clone(&roster));
    roster
}

pub async fn refresh_listed_roster() -> Result<std::sync::Arc<ListedRoster>> {
    let generation = db::mesh::roster_generation();
    let rows = list_raw().await?;
    let pki = pki_dir();
    let legacy = read_db(move |conn| Ok(!crate::trust_registry::require_bound(conn, &pki))).await?;
    Ok(publish_listed_roster(ListedRoster {
        generation,
        at_unix: utils::time::now().unix_seconds(),
        legacy,
        rows,
    }))
}

fn revalidate_listed_roster() -> bool {
    if listed_backoff().waiting() {
        return false;
    }
    let Some(in_flight) = LISTED_REFRESH.try_enter() else {
        return false;
    };
    let refresh = async move {
        let _in_flight = in_flight;
        let refreshed = refresh_listed_roster().await;
        if let Err(e) = &refreshed {
            tracing::debug!(error = %format!("{e:#}"), "listed roster refresh failed; serving the last published roster");
        }
        listed_backoff().record(refreshed.is_ok());
    };
    match db::db_path_override_snapshot() {
        Some(path) => drop(tokio::spawn(db::with_db_path(path, refresh))),
        None => drop(tokio::spawn(refresh)),
    }
    true
}

fn first_roster_fill() -> RosterFill {
    use futures::FutureExt;
    let mut slot = FIRST_FILL
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some(fill) = slot.as_ref().filter(|fill| fill.peek().is_none()) {
        return fill.clone();
    }
    let fill = async {
        if let Some(roster) = published_roster() {
            return Ok(roster);
        }
        INLINE_ROSTER_FILLS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        refresh_listed_roster().await
    };
    let task = match db::db_path_override_snapshot() {
        Some(path) => tokio::spawn(db::with_db_path(path, fill)),
        None => tokio::spawn(fill),
    };
    let shared = async move {
        match task.await {
            Ok(filled) => filled.map_err(std::sync::Arc::new),
            Err(e) => Err(std::sync::Arc::new(anyhow::Error::new(e))),
        }
    }
    .boxed()
    .shared();
    *slot = Some(shared.clone());
    drop(slot);
    shared
}

async fn first_listed_roster(budget: std::time::Duration) -> Result<std::sync::Arc<ListedRoster>> {
    tokio::time::timeout(budget, first_roster_fill())
        .await
        .map_err(|_| anyhow::anyhow!("the mesh roster did not load within {budget:?}"))?
        .map_err(|e| anyhow::anyhow!("{e:#}"))
}

pub async fn list_lite() -> Result<ListedRoster> {
    list_lite_within(FIRST_FILL_BUDGET).await
}

async fn list_lite_within(first_fill_budget: std::time::Duration) -> Result<ListedRoster> {
    let cached = match published_roster() {
        Some(roster) => {
            if roster.is_stale() {
                revalidate_listed_roster();
            }
            roster
        }
        None => first_listed_roster(first_fill_budget).await?,
    };
    let mut roster = ListedRoster::clone(&cached);
    for p in &mut roster.rows {
        if p.local {
            p.system = None;
            continue;
        }
        p.version = None;
        p.target = None;
        p.frontend = None;
        p.mode = None;
        p.channel = None;
        p.pinned_to = None;
        p.system = None;
        p.update_latest = None;
        p.update_available = None;
        p.update_checked_secs = None;
        if let Some(live) = crate::peer_info::liveness_if_fresh(&p.peer_id) {
            p.reachable = Some(live.reachable);
            p.version = live.version;
            p.probe_error = live.probe_error;
        } else {
            p.reachable = None;
        }
    }
    Ok(roster)
}

pub fn spawn_liveness_refresher() -> tokio::task::JoinHandle<()> {
    system::periodic::spawn(
        system::periodic::PeriodicSpec {
            name: "mesh.liveness.refresh",
            initial_delay: std::time::Duration::ZERO,
            interval: std::time::Duration::from_secs(10),
        },
        system::periodic::boxed(refresh_liveness_once),
    )
}

async fn refresh_liveness_once() -> Result<()> {
    const MAX_CONCURRENCY: usize = 8;
    const PROBE_TIMEOUT: std::time::Duration = std::time::Duration::from_millis(750);
    const WARM_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(2);

    let rows = refresh_listed_roster().await?.rows.clone();
    let sem = std::sync::Arc::new(tokio::sync::Semaphore::new(MAX_CONCURRENCY));
    let mut tasks = Vec::new();
    for p in rows.into_iter().filter(|p| !p.local) {
        if !db::reachability::should_dial(&p.peer_id, Instant::now()) {
            crate::peer_info::touch_liveness(&p.peer_id);
            continue;
        }
        let sem = std::sync::Arc::clone(&sem);
        let peer_id = p.peer_id;
        tasks.push(tokio::spawn(async move {
            let Ok(_permit) = sem.acquire().await else {
                return;
            };
            let live = match tokio::time::timeout(PROBE_TIMEOUT, ping(&peer_id)).await {
                Ok(pong) => crate::peer_info::PeerLiveness {
                    reachable: pong.ok,
                    version: pong.version,
                    probe_error: pong.error,
                },
                Err(_) => crate::peer_info::PeerLiveness {
                    reachable: false,
                    version: None,
                    probe_error: Some("probe timeout".to_owned()),
                },
            };
            let reachable = live.reachable;
            if db::reachability::record_probe(&peer_id, reachable, Instant::now()).became_reachable
            {
                db::reachability::notify_reachable(&peer_id);
            }
            crate::peer_info::put_liveness(&peer_id, live);
            if reachable {
                let warm = crate::peer_info::revalidate_as_node(&peer_id);
                if tokio::time::timeout(WARM_TIMEOUT, warm).await.is_err() {
                    tracing::debug!("mesh.liveness detail/update warm timed out for {peer_id}");
                }
            }
        }));
    }
    for t in tasks {
        if let Err(e) = t.await {
            tracing::debug!("mesh.liveness refresh probe join error: {e:#}");
        }
    }
    Ok(())
}

async fn list_enriched_impl() -> Result<Vec<MeshPeerDto>> {
    let own = local_peer_id();
    let own_for_blocking = own.clone();
    let (active, inactive): (Vec<MeshPeerDto>, Vec<MeshPeerDto>) =
        tokio::task::spawn_blocking(move || -> Result<(Vec<MeshPeerDto>, Vec<MeshPeerDto>)> {
            let peers = db::pool::Db::process().read(db::mesh::list_peer_summaries)?;
            Ok(peers
                .into_iter()
                .map(|p| {
                    let mut dto: MeshPeerDto = p.into();
                    if dto.peer_id == own_for_blocking {
                        dto.local = true;
                    }
                    dto
                })
                .partition(|p| p.status == "active"))
        })
        .await??;

    let saw_self = active.iter().any(|p| p.local) || inactive.iter().any(|p| p.local);

    let mut slots: Vec<Option<MeshPeerDto>> = (0..active.len()).map(|_| None).collect();
    let mut tasks = Vec::new();
    for (i, p) in active.into_iter().enumerate() {
        if p.local {
            if let Some(slot) = slots.get_mut(i) {
                *slot = Some(local_peer_row());
            }
        } else {
            tasks.push(tokio::spawn(async move { (i, enrich_remote(p).await) }));
        }
    }
    for t in tasks {
        match t.await {
            Ok((i, dto)) => {
                if let Some(slot) = slots.get_mut(i) {
                    *slot = Some(dto);
                }
            }
            Err(e) => tracing::debug!("system.list enrich task join error: {e:#}"),
        }
    }

    let mut out: Vec<MeshPeerDto> = slots.into_iter().flatten().collect();
    out.extend(inactive);

    if !saw_self {
        out.insert(0, local_peer_row());
    }

    crate::topology_infer::infer(&mut out);

    Ok(out)
}

async fn enrich_remote(mut p: MeshPeerDto) -> MeshPeerDto {
    let peer_id = p.peer_id.clone();
    if db::reachability::is_asleep(&peer_id) {
        p.asleep = true;
        p.reachable = None;
        p.probe_error = None;
        return p;
    }
    p.version = None;
    p.target = None;
    p.frontend = None;
    p.mode = None;
    p.channel = None;
    p.pinned_to = None;
    p.system = None;
    p.update_latest = None;
    p.update_available = None;
    p.update_checked_secs = None;
    let (detail, update) = tokio::join!(
        crate::peer_info::detail_as_node(&peer_id, false),
        crate::peer_info::update_as_node(&peer_id, false),
    );
    let liveness = crate::peer_info::liveness_if_fresh(&peer_id);
    match detail {
        Ok(observed) => {
            p.reachable =
                observed.reachable_within(crate::peer_info::DETAIL_TTL, liveness.as_ref());
            p.probe_error = observed.last_refresh_error;
            let rep = observed.value;
            p.version = Some(rep.version);
            p.target = Some(rep.target);
            p.frontend = Some(rep.frontend);
            p.mode = rep.mode;
            p.channel = rep.channel;
            p.pinned_to = rep.pinned_to;
            p.system = Some(rep.topology);
            p.latency_ms = None;
        }
        Err(e) => {
            p.reachable = liveness.as_ref().map(|live| live.reachable);
            p.probe_error = Some(format!("{e:#}"));
        }
    }
    if let Ok(u) = update.map(|observed| observed.value) {
        if u.version.is_some() {
            p.version.clone_from(&u.version);
        }
        if u.channel.is_some() {
            p.channel.clone_from(&u.channel);
        }
        p.pinned_to.clone_from(&u.pinned_to);
        p.update_latest.clone_from(&u.latest);
        p.update_available = Some(u.update_available);
        let now = utils::time::now().unix_seconds();
        p.update_checked_secs = Some(u64::try_from(now - u.checked_at).unwrap_or(0));
    }
    p
}

#[cfg(test)]
fn resolve_peer_addr(peers: &[pdb::PeerRow], input: &str) -> Result<String> {
    resolve_peer_row(peers, input).map(|p| p.peer_addr.clone())
}

fn resolve_peer_row<'a>(peers: &'a [pdb::PeerRow], input: &str) -> Result<&'a pdb::PeerRow> {
    if input.trim().is_empty() {
        return Err(contract::OrcaError::invalid(
            "peer: a blank peer selector matches no system; omit it to run here",
        )
        .with_code("args.invalid")
        .into());
    }
    let want = input.to_ascii_lowercase();
    let matches: Vec<&pdb::PeerRow> = peers
        .iter()
        .filter(|p| {
            p.departed_at.is_none()
                && (p.peer_id.to_ascii_lowercase() == want
                    || p.peer_hostname.to_ascii_lowercase() == want
                    || p.peer_addr.to_ascii_lowercase() == want)
        })
        .collect();
    match matches.as_slice() {
        [] => anyhow::bail!("no active paired peer matches '{input}'"),
        [one] => Ok(*one),
        many => {
            let mut addrs: Vec<String> = many
                .iter()
                .map(|p| p.peer_addr.to_ascii_lowercase())
                .collect();
            addrs.sort();
            addrs.dedup();
            if addrs.len() == 1
                && let Some(best) = many.iter().max_by_key(|p| p.last_seen_at)
            {
                return Ok(*best);
            }
            let ids: Vec<&str> = many.iter().map(|p| p.peer_id.as_str()).collect();
            anyhow::bail!(
                "ambiguous peer selector '{input}' matches {} peers across distinct addresses: {}; re-run with the peer_id form",
                many.len(),
                ids.join(", ")
            )
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn peer(id: &str, hostname: &str, addr: &str, departed: bool) -> pdb::PeerRow {
        pdb::PeerRow {
            peer_id: id.into(),
            peer_hostname: hostname.into(),
            peer_addr: addr.into(),
            peer_port: 12002,
            pubkey_fp: None,
            first_seen_at: 0,
            last_seen_at: 0,
            departed_at: if departed { Some(1) } else { None },
        }
    }

    #[test]
    fn purge_retry_doubles_up_to_the_cap() {
        assert_eq!(
            next_purge_retry(PURGE_RETRY_INITIAL),
            PURGE_RETRY_INITIAL * 2
        );
        assert_eq!(next_purge_retry(PURGE_RETRY_MAX), PURGE_RETRY_MAX);
        assert_eq!(
            next_purge_retry(PURGE_RETRY_MAX / 2 + PURGE_RETRY_INITIAL),
            PURGE_RETRY_MAX
        );
    }

    #[test]
    fn resolves_by_peer_id_case_insensitive() {
        let peers = vec![peer("abc", "host-e", "10.0.0.1", false)];
        assert_eq!(resolve_peer_addr(&peers, "ABC").unwrap(), "10.0.0.1");
    }

    #[test]
    fn resolves_by_hostname() {
        let peers = vec![peer("abc", "host-e", "10.0.0.1", false)];
        assert_eq!(resolve_peer_addr(&peers, "host-e").unwrap(), "10.0.0.1");
    }

    #[test]
    fn resolves_by_addr() {
        let peers = vec![peer("abc", "host-e", "10.0.0.1", false)];
        assert_eq!(resolve_peer_addr(&peers, "10.0.0.1").unwrap(), "10.0.0.1");
    }

    #[test]
    fn a_blank_selector_matches_no_peer() {
        let peers = vec![peer("abc", "", "", false)];
        for blank in ["", "  "] {
            let err = resolve_peer_row(&peers, blank).unwrap_err();
            let err = err
                .downcast_ref::<contract::OrcaError>()
                .expect("OrcaError");
            assert_eq!(err.kind, contract::ErrorKind::Invalid, "{blank:?}");
        }
    }

    #[test]
    fn departed_peers_are_skipped() {
        let peers = vec![peer("abc", "host-e", "10.0.0.1", true)];
        let err = resolve_peer_addr(&peers, "host-e").unwrap_err();
        assert!(err.to_string().contains("no active paired peer"));
    }

    #[test]
    fn no_match_errors_with_selector() {
        let peers = vec![peer("abc", "host-e", "10.0.0.1", false)];
        let err = resolve_peer_addr(&peers, "host-i").unwrap_err();
        assert!(err.to_string().contains("'host-i'"));
    }

    #[test]
    fn ambiguous_hostname_lists_peer_ids() {
        let peers = vec![
            peer("abc", "host-e", "10.0.0.1", false),
            peer("def", "host-e", "10.0.0.2", false),
        ];
        let err = resolve_peer_addr(&peers, "host-e").unwrap_err();
        let msg = err.to_string();
        assert!(msg.contains("ambiguous"), "got: {msg}");
        assert!(msg.contains("abc"), "got: {msg}");
        assert!(msg.contains("def"), "got: {msg}");
    }

    #[test]
    fn one_active_one_departed_with_same_hostname_is_not_ambiguous() {
        let peers = vec![
            peer("abc", "host-e", "10.0.0.1", true),
            peer("def", "host-e", "10.0.0.2", false),
        ];
        assert_eq!(resolve_peer_addr(&peers, "host-e").unwrap(), "10.0.0.2");
    }

    fn peer_seen(id: &str, hostname: &str, addr: &str, seen: i64) -> pdb::PeerRow {
        let mut p = peer(id, hostname, addr, false);
        p.last_seen_at = seen;
        p
    }

    #[test]
    fn same_host_prefixed_and_bare_id_one_address_is_not_ambiguous() {
        let peers = vec![
            peer_seen("019e7105-991", "node-12", "192.0.2.15", 100),
            peer_seen("019e7105-991", "node-12", "192.0.2.15", 90),
        ];
        assert_eq!(resolve_peer_addr(&peers, "node-12").unwrap(), "192.0.2.15");
    }

    #[test]
    fn multiple_stale_identities_one_address_collapse() {
        let peers = vec![
            peer_seen("019e7105-683", "nas-12", "192.0.2.11", 100),
            peer_seen("dd7a73cda622", "nas-12", "192.0.2.11", 100),
            peer_seen("dd7a73cda622", "nas-12", "192.0.2.11", 100),
        ];
        assert_eq!(resolve_peer_addr(&peers, "nas-12").unwrap(), "192.0.2.11");
    }

    #[test]
    fn same_hostname_distinct_addresses_still_ambiguous() {
        let peers = vec![
            peer_seen("abc", "host-e", "10.0.0.1", 100),
            peer_seen("def", "host-e", "10.0.0.2", 100),
        ];
        let err = resolve_peer_addr(&peers, "host-e").unwrap_err();
        assert!(err.to_string().contains("ambiguous"), "got: {err}");
    }

    #[test]
    fn resolve_peer_row_addr_match_is_case_insensitive() {
        let peers = vec![peer("abc", "host-e", "fe80::AB", false)];
        let row = resolve_peer_row(&peers, "FE80::ab").unwrap();
        assert_eq!(row.peer_id, "abc");
    }

    #[test]
    fn resolve_peer_row_collapse_prefers_the_most_recent() {
        let peers = vec![
            peer_seen("019e7105-991", "node-12", "192.0.2.15", 200),
            peer_seen("019e7105-991", "node-12", "192.0.2.15", 90),
            peer_seen("019e7105-991", "node-12", "192.0.2.15", 150),
        ];
        let row = resolve_peer_row(&peers, "node-12").unwrap();
        assert_eq!(row.last_seen_at, 200);
    }

    #[test]
    fn ping_output_omits_none_fields_on_failure() {
        let out = MeshPingOutput {
            ok: false,
            latency_ms: 0,
            error: Some("no such peer: nope".into()),
            peer_id: None,
            hostname: None,
            version: None,
        };
        let s = serde_json::to_string(&out).unwrap();
        assert_eq!(
            s,
            r#"{"ok":false,"latencyMs":0,"error":"no such peer: nope"}"#
        );
    }

    #[test]
    fn ping_output_success_carries_identity_fields() {
        let out = MeshPingOutput {
            ok: true,
            latency_ms: 7,
            error: None,
            peer_id: Some("abc".into()),
            hostname: Some("host-e".into()),
            version: Some("0.20.0".into()),
        };
        let s = serde_json::to_string(&out).unwrap();
        assert!(!s.contains("\"error\""), "error omitted when None: {s}");
        assert!(s.contains(r#""ok":true"#), "{s}");
        assert!(s.contains(r#""latencyMs":7"#), "{s}");
        assert!(s.contains(r#""peerId":"abc""#), "{s}");
        assert!(s.contains(r#""hostname":"host-e""#), "{s}");
        assert!(s.contains(r#""version":"0.20.0""#), "{s}");
    }

    #[test]
    fn discovery_row_dto_uses_discovery_state_key_and_omits_none_peer_id() {
        let dto = MeshDiscoveryRowDto {
            pubkey_fp: "fp1".into(),
            candidate_id: Some(utils::id::Id::mint()),
            peer_id: None,
            hostname: "host-e".into(),
            addr: "10.0.0.1".into(),
            port: 12002,
            discovery_state: "unclaimed".into(),
            can_invite: true,
            first_seen_at: 1,
            last_seen_at: 2,
        };
        let s = serde_json::to_string(&dto).unwrap();
        assert!(s.contains(r#""discovery_state":"unclaimed""#), "{s}");
        assert!(
            !s.contains(r#""state":"#),
            "must not emit bare `state`: {s}"
        );
        assert!(!s.contains("peer_id"), "None peer_id omitted: {s}");
        assert!(
            s.contains(&format!(
                r#""candidate_id":"{}""#,
                dto.candidate_id.as_ref().unwrap()
            )),
            "{s}"
        );
        let legacy = MeshDiscoveryRowDto {
            candidate_id: None,
            ..dto
        };
        let s = serde_json::to_string(&legacy).unwrap();
        assert!(
            !s.contains("candidate_id"),
            "absent candidate id omitted: {s}"
        );
    }

    #[test]
    fn pending_offer_dto_omits_optional_none_fields() {
        let dto = MeshPendingOfferDto {
            offer_id: "o1".into(),
            direction: "in".into(),
            peer_pubkey_fp: "fp1".into(),
            peer_hostname: "host-e".into(),
            peer_addr: "10.0.0.1".into(),
            peer_port: 12002,
            inviter_peer_id: None,
            mesh_id: None,
            expires_at: 100,
            ttl_secs: 42,
            created_at: 10,
        };
        let s = serde_json::to_string(&dto).unwrap();
        assert!(s.contains(r#""ttl_secs":42"#), "{s}");
        assert!(!s.contains("inviter_peer_id"), "None omitted: {s}");
        assert!(!s.contains("mesh_id"), "None omitted: {s}");
    }

    #[test]
    fn offer_output_round_trips() {
        let out = MeshOfferOutput {
            code: "ABCD-1234".into(),
            joiner_hostname: "host-e".into(),
            joiner_addr: "10.0.0.1".into(),
            joiner_port: 12002,
            joiner_pubkey_fp: "fp1".into(),
            offer_id: "o1".into(),
            expires_at: 999,
        };
        let s = serde_json::to_string(&out).unwrap();
        let back: MeshOfferOutput = serde_json::from_str(&s).unwrap();
        assert_eq!(back.code, "ABCD-1234");
        assert_eq!(back.joiner_port, 12002);
        assert_eq!(back.expires_at, 999);
    }

    #[test]
    fn recover_output_reports_cleared_flag() {
        let out = crate::MeshRecoverOutput {
            peer_id: "abc".into(),
            cleared: false,
        };
        let s = serde_json::to_string(&out).unwrap();
        assert_eq!(s, r#"{"peer_id":"abc","cleared":false}"#);
    }

    fn tmp_db() -> tempfile::NamedTempFile {
        tempfile::NamedTempFile::new().unwrap()
    }

    fn ensure_host_identity() {
        static DIR: std::sync::OnceLock<tempfile::TempDir> = std::sync::OnceLock::new();
        let dir = DIR.get_or_init(|| tempfile::tempdir().unwrap());
        drop(system::host_identity::init(dir.path()));
    }

    #[tokio::test]
    async fn discover_maps_discovery_rows_to_dtos() {
        let tmp = tmp_db();
        db::with_db_path(tmp.path().to_path_buf(), async move {
            let conn = db::open_default().unwrap();
            pdb::upsert_discovery(
                &conn,
                pdb::DiscoveredPeer {
                    pubkey_fp: "fp-1",
                    peer_id: None,
                    hostname: "host-e",
                    addr: "10.0.0.7",
                    port: 12002,
                    state: "unclaimed",
                    can_invite: true,
                },
            )
            .unwrap();
            drop(conn);
            let rows = discover().unwrap();
            assert_eq!(rows.len(), 1);
            let r = &rows[0];
            assert_eq!(r.pubkey_fp, "fp-1");
            assert_eq!(r.hostname, "host-e");
            assert_eq!(r.addr, "10.0.0.7");
            assert_eq!(r.port, 12002);
            assert_eq!(r.discovery_state, "unclaimed");
            assert!(r.can_invite);
            assert!(r.peer_id.is_none());
        })
        .await;
    }

    #[tokio::test]
    async fn discover_empty_on_fresh_db() {
        let tmp = tmp_db();
        db::with_db_path(tmp.path().to_path_buf(), async move {
            assert!(discover().unwrap().is_empty());
        })
        .await;
    }

    #[tokio::test]
    async fn pending_lists_only_inbound_with_positive_ttl() {
        let tmp = tmp_db();
        db::with_db_path(tmp.path().to_path_buf(), async move {
            let conn = db::open_default().unwrap();
            pdb::insert_pending_offer(
                &conn,
                pdb::NewPendingOffer {
                    offer_id: "offer-in",
                    direction: "in",
                    peer_pubkey_fp: "fp-in",
                    peer_hostname: "host-in",
                    peer_addr: "10.0.0.8",
                    peer_port: 12002,
                    code_hash: "hash-in",
                    mesh_ca_cert_pem: None,
                    inviter_peer_id: Some("inviter-1"),
                    mesh_id: Some("mesh-1"),
                    ttl_secs: 3600,
                    code_plain: None,
                    candidate_addrs: &[],
                },
            )
            .unwrap();
            pdb::insert_pending_offer(
                &conn,
                pdb::NewPendingOffer {
                    offer_id: "offer-out",
                    direction: "out",
                    peer_pubkey_fp: "fp-out",
                    peer_hostname: "host-out",
                    peer_addr: "10.0.0.9",
                    peer_port: 12002,
                    code_hash: "hash-out",
                    mesh_ca_cert_pem: None,
                    inviter_peer_id: None,
                    mesh_id: None,
                    ttl_secs: 3600,
                    code_plain: None,
                    candidate_addrs: &[],
                },
            )
            .unwrap();
            drop(conn);
            let rows = pending().unwrap();
            assert_eq!(rows.len(), 1, "only inbound offers surface");
            let r = &rows[0];
            assert_eq!(r.offer_id, "offer-in");
            assert_eq!(r.direction, "in");
            assert_eq!(r.inviter_peer_id.as_deref(), Some("inviter-1"));
            assert_eq!(r.mesh_id.as_deref(), Some("mesh-1"));
            assert!(r.ttl_secs > 0 && r.ttl_secs <= 3600, "ttl: {}", r.ttl_secs);
        })
        .await;
    }

    #[tokio::test]
    async fn cancel_offer_removes_outbound_rows_idempotently() {
        let tmp = tmp_db();
        db::with_db_path(tmp.path().to_path_buf(), async move {
            let conn = db::open_default().unwrap();
            pdb::insert_pending_offer(
                &conn,
                pdb::NewPendingOffer {
                    offer_id: "offer-out",
                    direction: "out",
                    peer_pubkey_fp: "fp-out",
                    peer_hostname: "host-out",
                    peer_addr: "10.0.0.9",
                    peer_port: 12002,
                    code_hash: "hash-out",
                    mesh_ca_cert_pem: None,
                    inviter_peer_id: None,
                    mesh_id: None,
                    ttl_secs: 3600,
                    code_plain: None,
                    candidate_addrs: &[],
                },
            )
            .unwrap();
            drop(conn);
            assert_eq!(cancel_offer("10.0.0.9", None).unwrap(), 1);
            assert_eq!(cancel_offer("10.0.0.9", None).unwrap(), 0);
        })
        .await;
    }

    #[tokio::test]
    async fn offer_errors_when_addr_not_in_discovery() {
        let tmp = tmp_db();
        db::with_db_path(tmp.path().to_path_buf(), async move {
            let Err(err) = offer("203.0.113.9", None, None).await else {
                panic!("expected offer to fail on empty discovery table");
            };
            assert!(
                err.to_string().contains("not found in mesh_discovery"),
                "got: {err:#}"
            );
        })
        .await;
    }

    fn seed_shared_addr(conn: &rusqlite::Connection) {
        for (fp, host) in [("fp-a", "host-a"), ("fp-b", "host-b")] {
            pdb::upsert_discovery(
                conn,
                pdb::DiscoveredPeer {
                    pubkey_fp: fp,
                    peer_id: None,
                    hostname: host,
                    addr: "127.0.0.1",
                    port: 12002,
                    state: "discovered",
                    can_invite: false,
                },
            )
            .unwrap();
            pdb::insert_pending_offer(
                conn,
                pdb::NewPendingOffer {
                    offer_id: &format!("old-{fp}"),
                    direction: "out",
                    peer_pubkey_fp: fp,
                    peer_hostname: host,
                    peer_addr: "127.0.0.1",
                    peer_port: 12002,
                    code_hash: "hash",
                    mesh_ca_cert_pem: None,
                    inviter_peer_id: None,
                    mesh_id: None,
                    ttl_secs: 3600,
                    code_plain: None,
                    candidate_addrs: &[],
                },
            )
            .unwrap();
        }
    }

    #[tokio::test]
    async fn offer_by_fp_picks_its_row_among_a_shared_addr() {
        let home = system::test_env::fresh_home();
        system::host_identity::init(&home).unwrap();
        pki::init_mesh_ca(&pki_dir(), "offer-test-host").unwrap();
        let tmp = tmp_db();
        db::with_db_path(tmp.path().to_path_buf(), async move {
            seed_shared_addr(&db::open_default().unwrap());
            let err = offer("127.0.0.1", Some(1), Some("fp-b")).await.unwrap_err();
            assert_eq!(err.to_string(), "dial 127.0.0.1:1", "{err:#}");
            let conn = db::open_default().unwrap();
            let mut out: Vec<_> = pdb::list_pending_offers(&conn, "out")
                .unwrap()
                .into_iter()
                .map(|r| {
                    (
                        r.offer_id.starts_with("old-"),
                        r.peer_pubkey_fp,
                        r.peer_hostname,
                    )
                })
                .collect();
            out.sort();
            assert_eq!(
                out,
                vec![
                    (false, "fp-b".to_owned(), "host-b".to_owned()),
                    (true, "fp-a".to_owned(), "host-a".to_owned()),
                ]
            );
        })
        .await;
    }

    #[tokio::test]
    async fn cancel_offer_by_fp_spares_the_other_joiner_at_a_shared_addr() {
        let tmp = tmp_db();
        db::with_db_path(tmp.path().to_path_buf(), async move {
            seed_shared_addr(&db::open_default().unwrap());
            assert_eq!(cancel_offer("127.0.0.1", Some("fp-b")).unwrap(), 1);
            let conn = db::open_default().unwrap();
            let left = pdb::list_pending_offers(&conn, "out").unwrap();
            assert_eq!(left.len(), 1);
            assert_eq!(left[0].peer_pubkey_fp, "fp-a");
        })
        .await;
    }

    #[tokio::test]
    async fn cancel_offer_by_ambiguous_addr_requires_an_id() {
        let tmp = tmp_db();
        db::with_db_path(tmp.path().to_path_buf(), async move {
            seed_shared_addr(&db::open_default().unwrap());
            let err = cancel_offer("127.0.0.1", None).unwrap_err();
            assert_eq!(
                err.to_string(),
                "127.0.0.1 matches 2 pending offers; pass --id to pick one"
            );
            let conn = db::open_default().unwrap();
            assert_eq!(pdb::list_pending_offers(&conn, "out").unwrap().len(), 2);
        })
        .await;
    }

    #[tokio::test]
    async fn offer_by_ambiguous_addr_requires_an_id() {
        let tmp = tmp_db();
        db::with_db_path(tmp.path().to_path_buf(), async move {
            seed_shared_addr(&db::open_default().unwrap());
            let Err(err) = offer("127.0.0.1", Some(1), None).await else {
                panic!("expected an ambiguous addr to be refused");
            };
            assert_eq!(
                err.to_string(),
                "127.0.0.1 matches 2 discovered candidates; pass --id to pick one"
            );
            let conn = db::open_default().unwrap();
            assert_eq!(pdb::list_pending_offers(&conn, "out").unwrap().len(), 2);
        })
        .await;
    }

    #[tokio::test]
    async fn recover_clears_departed_then_is_noop() {
        let tmp = tmp_db();
        db::with_db_path(tmp.path().to_path_buf(), async move {
            let pid = utils::id::new();
            let conn = db::open_default().unwrap();
            pdb::upsert_peer(
                &conn,
                pdb::PeerEndpoint {
                    peer_id: &pid,
                    hostname: "host-e",
                    addr: "10.0.0.1",
                    port: 12002,
                },
                Some("fp"),
                "ca",
            )
            .unwrap();
            pdb::mark_peer_departed(&conn, &pid).unwrap();
            drop(conn);
            let first = recover(&pid).unwrap();
            assert_eq!(first.peer_id, pid);
            assert!(first.cleared);
            assert!(!recover(&pid).unwrap().cleared);
        })
        .await;
    }

    #[tokio::test]
    async fn recover_unknown_peer_reports_not_cleared() {
        let tmp = tmp_db();
        db::with_db_path(tmp.path().to_path_buf(), async move {
            let out = recover(&utils::id::new()).unwrap();
            assert!(!out.cleared, "no row → nothing cleared");
        })
        .await;
    }

    #[serial_test::serial(env)]
    #[tokio::test]
    async fn secure_is_never_self_granted() {
        let _home = system::test_env::fresh_home();
        let tmp = tmp_db();
        db::with_db_path(tmp.path().to_path_buf(), async move {
            assert!(!get_secure().unwrap());
            let err = set_secure(true).await.unwrap_err();
            assert!(err.to_string().contains("promotion grant"), "{err}");
            assert!(!get_secure().unwrap());
            db::pool::with_pooled_or_open(|c| pdb::set_secure(c, true)).unwrap();
            assert!(!set_secure(false).await.unwrap());
            assert!(!get_secure().unwrap());
        })
        .await;
    }

    #[serial_test::serial(env)]
    #[tokio::test]
    async fn a_demoted_host_cannot_produce_a_ca_holder_proof() {
        let _home = system::test_env::fresh_home();
        let tmp = tmp_db();
        db::with_db_path(tmp.path().to_path_buf(), async move {
            let pki = pki_dir();
            pki::init_mesh_ca(&pki, "founder").unwrap();
            assert!(ca_holder_proof(&pki, "me", "n").is_some());
            set_secure_at(&pki, false, || async { true }).await.unwrap();
            assert!(ca_holder_proof(&pki, "me", "n").is_none());
        })
        .await;
    }

    #[tokio::test]
    async fn ping_unknown_peer_returns_no_such_peer_without_dialing() {
        let tmp = tmp_db();
        db::with_db_path(tmp.path().to_path_buf(), async move {
            let out = ping("nonexistent").await;
            assert!(!out.ok);
            assert_eq!(out.latency_ms, 0);
            assert!(out.peer_id.is_none());
            assert!(
                out.error
                    .as_deref()
                    .unwrap_or_default()
                    .contains("no such peer"),
                "got: {:?}",
                out.error
            );
        })
        .await;
    }

    #[test]
    fn a_peer_claiming_secure_without_a_ca_proof_is_not_a_ca_target() {
        let pki = tempfile::tempdir().unwrap();
        pki::init_mesh_ca(pki.path(), "holder").unwrap();
        let ca = std::fs::read_to_string(pki::mesh_ca_cert_path(pki.path())).unwrap();
        let nonce = utils::id::new();
        let claim: CaHolderReply =
            serde_json::from_str(r#"{"has_key":true,"secure":true}"#).unwrap();
        assert!(!proves_ca_with(
            &ca,
            "peer-x",
            &nonce,
            claim.proof.as_deref()
        ));
        let other = tempfile::tempdir().unwrap();
        pki::init_mesh_ca(other.path(), "other").unwrap();
        let forged = ca_holder_proof(other.path(), "peer-x", &nonce);
        assert!(!proves_ca_with(&ca, "peer-x", &nonce, forged.as_deref()));
        let real = ca_holder_proof(pki.path(), "peer-x", &nonce);
        assert!(proves_ca_with(&ca, "peer-x", &nonce, real.as_deref()));
        assert!(!proves_ca_with(&ca, "peer-y", &nonce, real.as_deref()));
    }

    #[test]
    fn reject_legacy_peer_cn_errors_on_unparseable_pem() {
        let err = reject_legacy_peer_cn("not a certificate", "server").unwrap_err();
        assert!(
            format!("{err:#}").contains("parse received server cert"),
            "got: {err:#}"
        );
    }

    #[test]
    fn reject_legacy_peer_cn_accepts_modern_cn() {
        let dir = tempfile::tempdir().unwrap();
        pki::init_mesh_ca(dir.path(), "24647a14a251e863cdf8dcee692f2915").unwrap();
        let pem = std::fs::read_to_string(pki::mesh_client_cert_path(dir.path())).unwrap();
        reject_legacy_peer_cn(&pem, "client").unwrap();
    }

    #[test]
    fn reject_legacy_peer_cn_rejects_peer_prefixed_cn() {
        let dir = tempfile::tempdir().unwrap();
        pki::init_mesh_ca(dir.path(), "peer.019e7105991").unwrap();
        let pem = std::fs::read_to_string(pki::mesh_client_cert_path(dir.path())).unwrap();
        let err = reject_legacy_peer_cn(&pem, "server").unwrap_err();
        let msg = format!("{err:#}");
        assert!(msg.contains("legacy"), "got: {msg}");
        assert!(msg.contains("peer.019e7105991"), "got: {msg}");
    }

    #[tokio::test]
    async fn leave_peer_unknown_errors_before_dial() {
        let tmp = tmp_db();
        db::with_db_path(tmp.path().to_path_buf(), async move {
            let Err(err) = leave_peer("nope").await else {
                panic!("expected leave_peer to fail for unknown peer");
            };
            assert!(err.to_string().contains("no such peer: nope"), "got: {err}");
        })
        .await;
    }

    #[tokio::test]
    async fn leave_self_on_empty_db_removes_nothing() {
        let tmp = tmp_db();
        db::with_db_path(tmp.path().to_path_buf(), async move {
            let out = leave_self().await.unwrap();
            assert_eq!(out.rows_removed, 0);
            assert!(out.peers.is_empty());
        })
        .await;
    }

    #[tokio::test]
    async fn forget_unknown_peer_removes_zero_rows_and_notifies_none() {
        let tmp = tmp_db();
        db::with_db_path(tmp.path().to_path_buf(), async move {
            let out = forget("ghost").await.unwrap();
            assert_eq!(out.peer_id, "ghost");
            assert_eq!(out.rows_removed, 0);
            assert!(out.notified.is_empty());
        })
        .await;
    }

    fn seed_peer(conn: &rusqlite::Connection, id: &str) {
        pdb::upsert_peer(
            conn,
            pdb::PeerEndpoint {
                peer_id: id,
                hostname: "host-x",
                addr: "127.0.0.1",
                port: 1,
            },
            Some("fp"),
            "ca",
        )
        .unwrap();
    }

    #[tokio::test]
    async fn leave_peer_found_deletes_rows_and_writes_tombstone() {
        let tmp = tmp_db();
        db::with_db_path(tmp.path().to_path_buf(), async move {
            let pid = utils::id::new();
            let conn = db::open_default().unwrap();
            seed_peer(&conn, &pid);
            drop(conn);

            let out = leave_peer(&pid).await.unwrap();
            assert_eq!(out.peer_id, pid);
            assert_eq!(out.rows_removed, 1);
            assert!(
                out.notify_result.starts_with("warn:"),
                "expected best-effort warn, got: {}",
                out.notify_result
            );
            let conn = db::open_default().unwrap();
            assert!(
                !pdb::list_peers(&conn)
                    .unwrap()
                    .iter()
                    .any(|p| p.peer_id == pid),
                "peer row must be deleted"
            );
        })
        .await;
    }

    #[tokio::test]
    async fn forget_with_live_member_fans_out_then_removes_target() {
        let tmp = tmp_db();
        db::with_db_path(tmp.path().to_path_buf(), async move {
            let target = utils::id::new();
            let member = utils::id::new();
            let conn = db::open_default().unwrap();
            seed_peer(&conn, &target);
            seed_peer(&conn, &member);
            drop(conn);

            let out = forget(&target).await.unwrap();
            assert_eq!(out.peer_id, target);
            assert_eq!(out.notified.len(), 1);
            assert_eq!(out.notified[0].peer_id, member);
            assert!(
                out.notified[0].result.starts_with("warn:"),
                "got: {}",
                out.notified[0].result
            );
            assert!(out.rows_removed >= 1);
            let conn = db::open_default().unwrap();
            let ids: Vec<String> = pdb::list_peers(&conn)
                .unwrap()
                .into_iter()
                .map(|p| p.peer_id)
                .collect();
            assert!(!ids.contains(&target), "target must be forgotten");
            assert!(ids.contains(&member), "member must survive");
        })
        .await;
    }

    #[tokio::test]
    async fn leave_self_iterates_all_paired_peers() {
        let tmp = tmp_db();
        db::with_db_path(tmp.path().to_path_buf(), async move {
            let a = utils::id::new();
            let b = utils::id::new();
            let conn = db::open_default().unwrap();
            seed_peer(&conn, &a);
            seed_peer(&conn, &b);
            drop(conn);

            let out = leave_self().await.unwrap();
            assert_eq!(out.rows_removed, 2);
            assert_eq!(out.peers.len(), 2);
            let conn = db::open_default().unwrap();
            assert!(pdb::list_peers(&conn).unwrap().is_empty());
        })
        .await;
    }

    #[tokio::test]
    async fn retire_superseded_identities_is_noop_without_shed_ids() {
        let tmp = tmp_db();
        db::with_db_path(tmp.path().to_path_buf(), async move {
            retire_superseded_identities().await;
        })
        .await;
    }

    #[tokio::test]
    async fn exec_unknown_peer_errors_at_resolution_before_dial() {
        let tmp = tmp_db();
        db::with_db_path(tmp.path().to_path_buf(), async move {
            let Err(err) = exec(
                "nope",
                "system.list",
                serde_json::json!({}),
                crate::CallOrigin::default(),
                None,
            )
            .await
            else {
                panic!("expected exec to fail for unknown peer");
            };
            assert!(
                err.to_string()
                    .contains("no active paired peer matches 'nope'"),
                "got: {err}"
            );
        })
        .await;
    }

    #[tokio::test]
    async fn dial_targets_includes_peer_addr_when_no_routes() {
        let tmp = tmp_db();
        db::with_db_path(tmp.path().to_path_buf(), async move {
            let pid = utils::id::new();
            let conn = db::open_default().unwrap();
            pdb::upsert_peer(
                &conn,
                pdb::PeerEndpoint {
                    peer_id: &pid,
                    hostname: "host-e",
                    addr: "10.0.9.9",
                    port: 12002,
                },
                Some("fp"),
                "ca",
            )
            .unwrap();
            let row = pdb::list_peers(&conn)
                .unwrap()
                .into_iter()
                .find(|p| p.peer_id == pid)
                .unwrap();
            let targets = dial_targets(&conn, &row);
            assert!(
                targets.iter().any(|t| t == "10.0.9.9"),
                "fallback must include the peer's stored addr, got: {targets:?}"
            );
        })
        .await;
    }

    #[test]
    fn local_peer_id_is_nonempty_and_stable() {
        ensure_host_identity();
        let a = local_peer_id();
        let b = local_peer_id();
        assert!(!a.is_empty(), "local peer id must not be empty");
        assert_eq!(a, b, "local peer id must be stable across calls");
    }

    #[test]
    fn leave_output_serializes_all_fields() {
        let out = MeshLeaveOutput {
            peer_id: "abc".into(),
            notify_result: "ok".into(),
            rows_removed: 2,
        };
        let s = serde_json::to_string(&out).unwrap();
        assert_eq!(s, r#"{"peerId":"abc","notifyResult":"ok","rowsRemoved":2}"#);
    }

    #[test]
    fn forget_output_carries_per_member_notices() {
        let out = crate::MeshForgetOutput {
            peer_id: "ghost".into(),
            rows_removed: 3,
            notified: vec![crate::MeshForgetNotice {
                peer_id: "member-1".into(),
                result: "notified".into(),
            }],
        };
        let s = serde_json::to_string(&out).unwrap();
        assert!(s.contains(r#""peerId":"ghost""#), "{s}");
        assert!(s.contains(r#""rowsRemoved":3"#), "{s}");
        assert!(s.contains(r#""result":"notified""#), "{s}");
        let back: crate::MeshForgetOutput = serde_json::from_str(&s).unwrap();
        assert_eq!(back.notified.len(), 1);
        assert_eq!(back.notified[0].peer_id, "member-1");
    }

    #[test]
    fn leave_self_output_round_trips() {
        let out = crate::MeshLeaveSelfOutput {
            rows_removed: 1,
            peers: vec![crate::MeshLeaveSelfResult {
                peer_id: "abc".into(),
                notify_result: "warn: refused".into(),
            }],
        };
        let s = serde_json::to_string(&out).unwrap();
        let back: crate::MeshLeaveSelfOutput = serde_json::from_str(&s).unwrap();
        assert_eq!(back.rows_removed, 1);
        assert_eq!(back.peers.len(), 1);
        assert_eq!(back.peers[0].notify_result, "warn: refused");
    }

    #[test]
    fn accept_output_round_trips() {
        let out = MeshAcceptOutput {
            mesh_id: "mesh-1".into(),
            inviter_peer_id: "inv".into(),
            inviter_hostname: "host-i".into(),
            inviter_addr: "10.0.0.3".into(),
            inviter_port: 12002,
            secure: false,
        };
        let s = serde_json::to_string(&out).unwrap();
        let back: MeshAcceptOutput = serde_json::from_str(&s).unwrap();
        assert_eq!(back.mesh_id, "mesh-1");
        assert_eq!(back.inviter_peer_id, "inv");
        assert_eq!(back.inviter_port, 12002);
        assert!(!back.secure);
    }

    #[test]
    fn cert_status_output_omits_none_cert_infos_and_keeps_version() {
        let out = MeshCertStatusOutput {
            membership: pki::MeshMembership::default(),
            version: "0.20.0".into(),
            secure: false,
            mesh_ca: None,
            leaf_server: Some(crate::CertInfo {
                cn: String::new(),
                fingerprint: String::new(),
                issued_at: 0,
                expires_at: 0,
                days_remaining: 42,
            }),
            leaf_client: None,
            ca_previous: None,
            bootstrap: None,
        };
        let s = serde_json::to_string(&out).unwrap();
        assert!(s.contains(r#""version":"0.20.0""#), "{s}");
        assert!(s.contains(r#""daysRemaining":42"#), "{s}");
        assert!(s.contains("leafServer"), "{s}");
        assert!(!s.contains("meshCa"), "None meshCa omitted: {s}");
        assert!(!s.contains("leafClient"), "None leafClient omitted: {s}");
    }

    #[test]
    fn cert_status_reports_compiled_version_and_secure_false() {
        let out = cert_status().unwrap();
        let expected = utils::build_info::version();
        assert_eq!(out.version, expected, "version must be the compiled value");
        assert!(
            !out.secure,
            "cert_status always reports secure=false; status() layers the db flag on top"
        );
    }

    #[tokio::test]
    async fn status_layers_db_secure_over_cert_status() {
        let tmp = tmp_db();
        db::with_db_path(tmp.path().to_path_buf(), async move {
            let out = status().unwrap();
            assert!(!out.secure, "fresh db defaults secure=false");
            let expected = utils::build_info::version();
            assert_eq!(out.version, expected);
            db::pool::with_pooled_or_open(|c| pdb::set_secure(c, true)).unwrap();
            assert!(
                status().unwrap().secure,
                "status() must layer the db secure flag on top of cert_status"
            );
        })
        .await;
    }

    #[tokio::test]
    async fn local_peer_row_carries_local_identity() {
        ensure_host_identity();
        let tmp = tmp_db();
        db::with_db_path(tmp.path().to_path_buf(), async move {
            let me = local_peer_row();
            assert!(me.local, "the synthetic row is flagged local");
            assert_eq!(me.peer_id, local_peer_id(), "carries the real machine id");
            assert_eq!(me.hostname, system::host_identity::display_hostname());
            assert_eq!(me.status, "active");
            assert_eq!(me.reachable, Some(true));
            assert_eq!(me.latency_ms, Some(0));
            assert_eq!(me.port, mesh_port());
            let expected = utils::build_info::version();
            assert_eq!(me.version.as_deref(), Some(expected));
            assert!(!me.addr.is_empty(), "addr must never be empty");
        })
        .await;
    }

    #[tokio::test]
    async fn accept_unknown_code_errors_before_any_dial() {
        let tmp = tmp_db();
        db::with_db_path(tmp.path().to_path_buf(), async move {
            let Err(err) = accept("WXYZ-0000").await else {
                panic!("expected accept to fail for an unknown code");
            };
            assert!(
                err.to_string()
                    .contains("no pending offer matches that code"),
                "got: {err:#}"
            );
        })
        .await;
    }

    #[tokio::test]
    async fn accept_offer_without_mesh_ca_errors_before_dial() {
        ensure_host_identity();
        let tmp = tmp_db();
        db::with_db_path(tmp.path().to_path_buf(), async move {
            let code = "PAIR-1234";
            let conn = db::open_default().unwrap();
            pdb::insert_pending_offer(
                &conn,
                pdb::NewPendingOffer {
                    offer_id: "offer-in",
                    direction: "in",
                    peer_pubkey_fp: "fp-in",
                    peer_hostname: "host-in",
                    peer_addr: "10.0.0.8",
                    peer_port: 12002,
                    code_hash: &pdb::hash_code(code),
                    mesh_ca_cert_pem: None,
                    inviter_peer_id: Some("inviter-1"),
                    mesh_id: Some("mesh-1"),
                    ttl_secs: 3600,
                    code_plain: None,
                    candidate_addrs: &[],
                },
            )
            .unwrap();
            drop(conn);
            let Err(err) = accept(code).await else {
                panic!("expected accept to fail without a mesh CA cert");
            };
            assert!(
                err.to_string().contains("offer has no mesh CA cert"),
                "got: {err:#}"
            );
        })
        .await;
    }

    #[tokio::test]
    async fn cancel_offer_no_match_returns_zero() {
        let tmp = tmp_db();
        db::with_db_path(tmp.path().to_path_buf(), async move {
            assert_eq!(cancel_offer("198.51.100.1", None).unwrap(), 0);
        })
        .await;
    }

    #[tokio::test]
    async fn cancel_offer_leaves_inbound_offers_untouched() {
        let tmp = tmp_db();
        db::with_db_path(tmp.path().to_path_buf(), async move {
            let conn = db::open_default().unwrap();
            pdb::insert_pending_offer(
                &conn,
                pdb::NewPendingOffer {
                    offer_id: "offer-in",
                    direction: "in",
                    peer_pubkey_fp: "fp-in",
                    peer_hostname: "host-in",
                    peer_addr: "10.0.0.42",
                    peer_port: 12002,
                    code_hash: "hash-in",
                    mesh_ca_cert_pem: None,
                    inviter_peer_id: None,
                    mesh_id: None,
                    ttl_secs: 3600,
                    code_plain: None,
                    candidate_addrs: &[],
                },
            )
            .unwrap();
            drop(conn);
            assert_eq!(
                cancel_offer("10.0.0.42", None).unwrap(),
                0,
                "inbound offers are not outbound and must survive cancel_offer"
            );
            let conn = db::open_default().unwrap();
            assert_eq!(
                pdb::list_pending_offers(&conn, "in").unwrap().len(),
                1,
                "the inbound offer is still present"
            );
        })
        .await;
    }

    #[tokio::test]
    async fn pending_empty_on_fresh_db() {
        let tmp = tmp_db();
        db::with_db_path(tmp.path().to_path_buf(), async move {
            assert!(pending().unwrap().is_empty());
        })
        .await;
    }

    #[tokio::test]
    async fn discover_preserves_claimed_peer_id_and_can_invite_false() {
        let tmp = tmp_db();
        db::with_db_path(tmp.path().to_path_buf(), async move {
            let conn = db::open_default().unwrap();
            pdb::upsert_discovery(
                &conn,
                pdb::DiscoveredPeer {
                    pubkey_fp: "fp-claimed",
                    peer_id: Some("peer-77"),
                    hostname: "host-c",
                    addr: "10.0.0.77",
                    port: 12002,
                    state: "claimed",
                    can_invite: false,
                },
            )
            .unwrap();
            drop(conn);
            let rows = discover().unwrap();
            assert_eq!(rows.len(), 1);
            let r = &rows[0];
            assert_eq!(r.peer_id.as_deref(), Some("peer-77"));
            assert_eq!(r.discovery_state, "claimed");
            assert!(!r.can_invite, "claimed row is not invitable");
        })
        .await;
    }

    #[test]
    fn resolve_peer_row_distinct_addresses_bails_with_all_ids() {
        let peers = vec![
            peer_seen("id-a", "dup", "10.0.0.1", 100),
            peer_seen("id-b", "dup", "10.0.0.2", 100),
        ];
        let err = resolve_peer_row(&peers, "dup").unwrap_err();
        let msg = err.to_string();
        assert!(msg.contains("ambiguous"), "got: {msg}");
        assert!(msg.contains("id-a") && msg.contains("id-b"), "got: {msg}");
        assert!(msg.contains("distinct addresses"), "got: {msg}");
    }

    #[tokio::test]
    async fn forget_skips_departed_members_in_fanout() {
        let tmp = tmp_db();
        db::with_db_path(tmp.path().to_path_buf(), async move {
            let target = utils::id::new();
            let live = utils::id::new();
            let departed = utils::id::new();
            let conn = db::open_default().unwrap();
            seed_peer(&conn, &target);
            seed_peer(&conn, &live);
            seed_peer(&conn, &departed);
            pdb::mark_peer_departed(&conn, &departed).unwrap();
            drop(conn);

            let out = forget(&target).await.unwrap();
            assert_eq!(out.notified.len(), 1, "only the live member is notified");
            assert_eq!(out.notified[0].peer_id, live);
        })
        .await;
    }

    fn roster_row(n: usize) -> MeshPeerDto {
        MeshPeerDto {
            peer_id: format!("019f9f7b-1176-7e40-9e30-{n:012}"),
            hostname: format!("host-{n}"),
            addr: "10.0.0.1".into(),
            port: 12002,
            last_seen_at: 0,
            trust_wire: None,
            status: "active".into(),
            routes: Routes::new(),
            local: false,
            reachable: None,
            latency_ms: None,
            probe_error: None,
            version: Some("v".into()),
            target: Some("t".into()),
            frontend: None,
            mode: None,
            channel: None,
            pinned_to: None,
            update_latest: Some("v2".into()),
            update_available: Some(true),
            update_checked_secs: Some(1),
            asleep: false,
            system: Some(system::system_info_types::TopologyFacts::default()),
            pubkey_fp: None,
            plugin_tools: Vec::new(),
        }
    }

    #[tokio::test]
    async fn the_lite_roster_answers_from_memory_thin_and_within_budget() {
        const ROWS: usize = 500;
        const MAX_BYTES_PER_ROW: usize = 512;
        let generation = db::mesh::roster_generation();
        publish_listed_roster(ListedRoster {
            generation,
            at_unix: 42,
            legacy: false,
            rows: (0..ROWS).map(roster_row).collect(),
        });

        let started = Instant::now();
        let roster = list_lite().await.unwrap();
        let elapsed = started.elapsed();

        assert!(
            elapsed < std::time::Duration::from_millis(30),
            "{elapsed:?}"
        );
        assert_eq!(db::mesh::roster_generation(), generation);
        assert_eq!(roster.at_unix, 42);
        assert_eq!(roster.rows.len(), ROWS);
        assert!(
            roster
                .rows
                .iter()
                .all(|p| p.system.is_none() && p.update_latest.is_none() && p.target.is_none())
        );
        let bytes = serde_json::to_vec(&roster.rows).unwrap().len();
        assert!(bytes < ROWS * MAX_BYTES_PER_ROW, "{bytes} bytes");
    }

    #[test]
    fn a_roster_write_invalidates_the_listed_roster() {
        let generation = db::mesh::roster_generation();
        publish_listed_roster(ListedRoster {
            generation,
            at_unix: 0,
            legacy: false,
            rows: Vec::new(),
        });
        assert!(!published_roster().unwrap().is_stale());
        db::mesh::roster_written();
        assert!(published_roster().unwrap().is_stale());
    }

    fn peer_id(n: usize) -> String {
        format!("019f0000-0000-7000-8000-{n:012}")
    }

    fn store_peer(conn: &rusqlite::Connection, n: usize) {
        let id = peer_id(n);
        let hostname = format!("host-{n}");
        pdb::upsert_peer(
            conn,
            pdb::PeerEndpoint {
                peer_id: &id,
                hostname: &hostname,
                addr: "10.0.0.1",
                port: 12002,
            },
            None,
            "",
        )
        .unwrap();
    }

    async fn settle_listed_refresh() {
        let settled = async {
            while LISTED_REFRESH.in_flight() {
                tokio::time::sleep(std::time::Duration::from_millis(1)).await;
            }
        };
        tokio::time::timeout(std::time::Duration::from_secs(5), settled)
            .await
            .expect("the listed roster refresh did not settle within 5s");
    }

    fn lists_host(roster: &ListedRoster, n: usize) -> bool {
        let id = peer_id(n);
        roster.rows.iter().any(|p| p.peer_id == id)
    }

    fn race_revalidations(racers: usize) -> usize {
        let runtime = tokio::runtime::Handle::current();
        let barrier = std::sync::Barrier::new(racers);
        std::thread::scope(|scope| {
            let mut handles = Vec::with_capacity(racers);
            for _ in 0..racers {
                handles.push(scope.spawn(|| {
                    let _entered = runtime.enter();
                    barrier.wait();
                    revalidate_listed_roster()
                }));
            }
            handles
                .into_iter()
                .map(|racer| racer.join().is_ok_and(|won| won))
                .filter(|won| *won)
                .count()
        })
    }

    fn spawn_roster_writer(
        path: std::path::PathBuf,
        writing: std::sync::Arc<std::sync::atomic::AtomicBool>,
        peers: usize,
    ) -> std::thread::JoinHandle<()> {
        std::thread::spawn(move || {
            db::with_thread_db_path(&path, || {
                let conn = db::open_default().unwrap();
                let mut n = 0;
                while writing.load(std::sync::atomic::Ordering::Acquire) {
                    store_peer(&conn, n % peers);
                    n += 1;
                }
            });
        })
    }

    #[tokio::test]
    async fn a_stale_roster_answers_immediately_and_schedules_exactly_one_refresh() {
        ensure_host_identity();
        let tmp = tmp_db();
        db::with_db_path(tmp.path().to_path_buf(), async move {
            publish_listed_roster(ListedRoster {
                generation: db::mesh::roster_generation(),
                at_unix: 42,
                legacy: false,
                rows: vec![roster_row(0)],
            });
            db::mesh::roster_written();

            for _ in 0..16 {
                let roster = list_lite().await.unwrap();
                assert_eq!(roster.at_unix, 42);
                assert_eq!(roster.rows.len(), 1);
            }
            assert!(LISTED_REFRESH.in_flight());
            assert!(!revalidate_listed_roster());

            settle_listed_refresh().await;
            assert!(!published_roster().unwrap().is_stale());
        })
        .await;
    }

    #[tokio::test]
    async fn the_listed_roster_converges_after_a_roster_write() {
        ensure_host_identity();
        let tmp = tmp_db();
        db::with_db_path(tmp.path().to_path_buf(), async move {
            let before = list_lite().await.unwrap();
            assert!(!lists_host(&before, 7));

            store_peer(&db::open_default().unwrap(), 7);
            let stale = list_lite().await.unwrap();
            assert!(!lists_host(&stale, 7));

            settle_listed_refresh().await;
            assert!(lists_host(&list_lite().await.unwrap(), 7));
        })
        .await;
    }

    #[tokio::test]
    async fn concurrent_revalidations_start_a_single_refresh() {
        ensure_host_identity();
        let tmp = tmp_db();
        db::with_db_path(tmp.path().to_path_buf(), async move {
            let started = race_revalidations(32);
            assert_eq!(started, 1);
            settle_listed_refresh().await;
            assert!(revalidate_listed_roster());
            settle_listed_refresh().await;
        })
        .await;
    }

    #[tokio::test]
    async fn the_listed_roster_stays_fast_while_the_roster_is_written() {
        const PEERS: usize = 50;
        const CALLS: usize = 400;
        ensure_host_identity();
        let tmp = tmp_db();
        let path = tmp.path().to_path_buf();
        db::with_db_path(path.clone(), async move {
            let conn = db::open_default().unwrap();
            for n in 0..PEERS {
                store_peer(&conn, n);
            }
            drop(conn);
            list_lite().await.unwrap();
            let fills = INLINE_ROSTER_FILLS.load(std::sync::atomic::Ordering::Relaxed);

            let writing = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
            let writer = spawn_roster_writer(path, std::sync::Arc::clone(&writing), PEERS);

            let mut samples = Vec::with_capacity(CALLS);
            for _ in 0..CALLS {
                let started = Instant::now();
                let roster = list_lite().await.unwrap();
                samples.push(started.elapsed());
                assert!(roster.rows.len() >= PEERS);
                tokio::task::yield_now().await;
            }
            writing.store(false, std::sync::atomic::Ordering::Release);
            writer.join().unwrap();
            settle_listed_refresh().await;

            samples.sort();
            let p95 = samples[CALLS * 95 / 100];
            println!("system.list p95 = {p95:?}");
            assert_eq!(
                INLINE_ROSTER_FILLS.load(std::sync::atomic::Ordering::Relaxed),
                fills
            );
            assert!(p95 < std::time::Duration::from_millis(25), "p95 {p95:?}");
        })
        .await;
    }

    #[tokio::test]
    async fn concurrent_cold_callers_share_one_roster_fill() {
        ensure_host_identity();
        let tmp = tmp_db();
        db::with_db_path(tmp.path().to_path_buf(), async move {
            let callers = (0..8).map(|_| list_lite_within(std::time::Duration::from_mins(1)));
            for roster in futures::future::join_all(callers).await {
                roster.unwrap();
            }
            assert_eq!(
                INLINE_ROSTER_FILLS.load(std::sync::atomic::Ordering::Relaxed),
                1
            );
        })
        .await;
    }

    #[test]
    fn a_failed_refresh_backs_off_doubling_to_thirty_seconds() {
        let mut state = RefreshBackoff {
            backoff: LISTED_REFRESH_BACKOFF,
            retry_at: None,
        };
        assert!(!state.waiting());
        let delays: Vec<std::time::Duration> = (0..7)
            .map(|_| {
                let before = Instant::now();
                state.record(false);
                state.retry_at.unwrap() - before
            })
            .collect();
        assert!(state.waiting());
        let secs: Vec<u64> = delays.iter().map(std::time::Duration::as_secs).collect();
        assert_eq!(secs, [1, 2, 4, 8, 16, 30, 30]);
        state.record(true);
        assert!(!state.waiting());
    }
}
