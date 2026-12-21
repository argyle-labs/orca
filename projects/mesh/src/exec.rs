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

/// Refuse to install a mesh leaf cert whose Subject CN carries the legacy
/// `peer.<id>` prefix retired in rc.16. A lagging inviter that hasn't been
/// upgraded would otherwise re-introduce the duplicate-mesh_peers flip — fail
/// loud per feedback_no_id_prefixes so the operator notices and upgrades the
/// inviting peer rather than silently re-pairing through a stale CN.
fn reject_legacy_peer_cn(cert_pem: &str, role: &str) -> Result<()> {
    let summary = utils::pki::cert_summary(cert_pem)
        .with_context(|| format!("parse received {role} cert"))?;
    anyhow::ensure!(
        !summary.cn.starts_with("peer."),
        "stale peer issued legacy `peer.<id>` {role} CN ({}); refusing to install — upgrade the inviting peer to rc.16+ and retry",
        summary.cn
    );
    Ok(())
}

pub async fn accept(code: &str) -> Result<MeshAcceptOutput> {
    let offer = db::pool::with_pooled_or_open(|conn| {
        pdb::find_pending_offer_by_code(conn, code)?
            .context("no pending offer matches that code (mistyped, expired, or already used?)")
    })?;

    let pki_d = pki_dir();
    std::fs::create_dir_all(utils::pki::mesh_dir(&pki_d))?;
    let ca_pem = offer
        .mesh_ca_cert_pem
        .as_deref()
        .context("offer has no mesh CA cert")?;
    utils::pki::install_joined_mesh_ca(&pki_d, ca_pem)?;

    let peer_cn = system::host_identity::machine_id().to_owned();
    let display_name = system::host_identity::display_hostname().to_owned();
    let (csr_client_pem, client_key_pem) =
        utils::pki::build_peer_csr(&peer_cn, utils::pki::PeerRole::Client)?;
    let (csr_server_pem, server_key_pem) =
        utils::pki::build_peer_csr(&peer_cn, utils::pki::PeerRole::Server)?;

    let signing = utils::pki::load_or_init_bootstrap_key(&pki_d)?;
    #[derive(serde::Serialize)]
    struct ConfirmBody<'a> {
        code: &'a str,
        joiner_hostname: &'a str,
        csr_client_pem: &'a str,
        csr_server_pem: &'a str,
        joiner_display_name: &'a str,
    }
    let body = ConfirmBody {
        code,
        joiner_hostname: &peer_cn,
        csr_client_pem: &csr_client_pem,
        csr_server_pem: &csr_server_pem,
        joiner_display_name: &display_name,
    };
    let env = utils::pki::sign_envelope(&signing, &body)?;

    // Try each candidate address the inviter advertised (fallback: the single
    // stored addr), pinned to the inviter's bootstrap fp. The pin is the
    // security anchor — a candidate pointing at the wrong host fails the
    // handshake and we move on — so re-pair works as long as ANY advertised
    // address reaches the real inviter, even when the offer-push TLS source IP
    // was a tunnel address rather than the inviter's bootstrap listener.
    let params = serde_json::to_value(&env)?;
    let candidates: Vec<String> = if offer.candidate_addrs.is_empty() {
        vec![offer.peer_addr.clone()]
    } else {
        offer.candidate_addrs.clone()
    };
    let mut resp_value = None;
    let mut dialed_addr = offer.peer_addr.clone();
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
            Ok(v) => {
                dialed_addr = addr.clone();
                resp_value = Some(v);
                break;
            }
            Err(e) => last_err = Some(e),
        }
    }
    let resp_value = resp_value.ok_or_else(|| {
        last_err
            .unwrap_or_else(|| anyhow::anyhow!("no candidate addresses to dial"))
            .context(format!(
                "mesh/join-confirm over bootstrap channel failed (tried {} address(es): {})",
                candidates.len(),
                candidates.join(", ")
            ))
    })?;

    #[derive(serde::Deserialize)]
    struct Resp {
        client_cert_pem: String,
        server_cert_pem: String,
        ca_cert_pem: String,
        inviter_peer_id: String,
        mesh_id: String,
    }
    let r: Resp = serde_json::from_value(resp_value)?;

    // Defensive: a lagging peer (pre-rc.16) may still sign certs with the
    // old `peer.<id>` CN convention. Installing one re-introduces the
    // duplicate-mesh_peers flip that rc.16 fixed. Fail loud per
    // feedback_no_id_prefixes — operator re-pairs against a current peer
    // rather than silently swallowing a legacy CN.
    reject_legacy_peer_cn(&r.server_cert_pem, "server")?;
    reject_legacy_peer_cn(&r.client_cert_pem, "client")?;

    let server_dir = utils::pki::mesh_dir(&pki_d).join("server");
    let client_dir = utils::pki::mesh_dir(&pki_d).join("client");
    std::fs::create_dir_all(&server_dir)?;
    std::fs::create_dir_all(&client_dir)?;
    std::fs::write(
        utils::pki::mesh_server_cert_path(&pki_d),
        &r.server_cert_pem,
    )?;
    std::fs::write(utils::pki::mesh_server_key_path(&pki_d), &server_key_pem)?;
    std::fs::write(
        utils::pki::mesh_client_cert_path(&pki_d),
        &r.client_cert_pem,
    )?;
    std::fs::write(utils::pki::mesh_client_key_path(&pki_d), &client_key_pem)?;

    db::pool::with_pooled_or_open(|conn| {
        pdb::set_secure(conn, false)?;
        utils::pki::remove_mesh_ca_keys(&pki_d)?;
        pdb::set_mesh_id(conn, &r.mesh_id)?;
        pdb::upsert_peer(
            conn,
            pdb::PeerEndpoint {
                peer_id: &r.inviter_peer_id,
                hostname: &offer.peer_hostname,
                addr: &dialed_addr,
                port: offer.peer_port,
            },
            Some(&offer.peer_pubkey_fp),
            &r.ca_cert_pem,
        )?;
        // Joiner-side counterpart to handle_join_confirm's clear: an
        // authenticated accept re-admits the INVITER, so supersede any stale
        // forget-tombstone for it. Without this the joiner's resurrection guard
        // reaps the inviter row within one replication cycle — the inviter (e.g.
        // the CA/founder) then vanishes from every joiner's roster and can't be
        // verified, so all mesh exec to/from it is refused. Mirrors the
        // inviter-side fix; clear is a no-op when no tombstone is present.
        if let Err(e) = pdb::clear_forget_tombstone(conn, &r.inviter_peer_id) {
            tracing::warn!(
                "[mesh] accept: clear forget-tombstone for inviter {} failed: {e:#}",
                r.inviter_peer_id
            );
        }
        pdb::delete_pending_offer(conn, &offer.offer_id)?;
        Ok(())
    })?;

    Ok(MeshAcceptOutput {
        mesh_id: r.mesh_id,
        inviter_peer_id: r.inviter_peer_id,
        inviter_hostname: offer.peer_hostname,
        inviter_addr: dialed_addr,
        inviter_port: offer.peer_port,
        secure: false,
    })
}

/// Ordered dial targets for a peer: the `addresses[]` channels (via the
/// dialer) then the legacy `peer_addr` fallback. A stale legacy `peer_addr` —
/// e.g. left behind by a wired→wireless interface change — no longer
/// dead-ends a notify as long as the peer advertises any live address.
///
/// Synchronous by design: the `rusqlite::Connection` is not `Sync`, so callers
/// must build targets *before* awaiting the dial (holding `&conn` across an
/// `.await` would make the enclosing future non-`Send`).
fn dial_targets(conn: &rusqlite::Connection, peer: &pdb::PeerRow) -> Vec<String> {
    crate::dialer::dial_targets_for_peer(conn, &peer.peer_id, &peer.peer_addr)
        .unwrap_or_else(|_| vec![peer.peer_addr.clone()])
}

/// Send a one-shot mesh method to the first reachable target, retrying the rest
/// on connect failure. Holds no DB handle, so it's safe to `.await`.
// JSON-RPC params/result are opaque at the wire boundary — same rationale as
// the file-level allow in listener.rs / bootstrap.rs.
#[allow(clippy::disallowed_types)]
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
            latency_ms: start.elapsed().as_millis() as u32,
            error: None,
            peer_id: Some(r.peer_id),
            hostname: Some(r.hostname),
            version: Some(r.version),
        },
        Err(e) => MeshPingOutput {
            ok: false,
            latency_ms: start.elapsed().as_millis() as u32,
            error: Some(e.to_string()),
            peer_id: None,
            hostname: None,
            version: None,
        },
    }
}

pub fn discover() -> Result<Vec<MeshDiscoveryRowDto>> {
    let rows = db::pool::with_pooled_or_open(pdb::list_discovery)?;
    Ok(rows
        .into_iter()
        .map(|r| MeshDiscoveryRowDto {
            pubkey_fp: r.pubkey_fp,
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
    let rows = db::pool::with_pooled_or_open(|conn| pdb::list_pending_offers(conn, "in"))?;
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
            .filter(|r| match pubkey_fp {
                Some(fp) => r.pubkey_fp == fp,
                None => r.addr == addr || format!("{}:{}", r.addr, r.port) == addr,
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

        let mesh_id = pdb::get_mesh_id(conn)?.unwrap_or_else(|| "default".to_owned());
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

    push_offer(&d.hostname, &d.addr, port, &d.pubkey_fp, &code, &mesh_id).await?;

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

/// Cancel outbound pending offers to one joiner, by `pubkey_fp` when given,
/// else by `addr` — refused when several joiners share `addr`. Used by the
/// `mesh.cancel_offer` tool when an operator wants to clear a stuck
/// pairing handshake without waiting for the TTL. Returns the number of
/// rows removed (0 if none matched).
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

/// Joiner-initiated pairing: dial the inviter directly (no mDNS), request an
/// offer with an admin-issued join token, and accept — returning the established membership. Delegates to
/// [`crate::mesh::cli::mesh_join_core`], the single implementation shared with the CLI
/// so every surface (CLI / MCP / REST) pairs identically. `port` overrides any
/// port embedded in `inviter_addr`.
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
    if !utils::pki::has_mesh_ca_key(&pki_dir()) {
        anyhow::bail!("this host holds no mesh CA key and cannot admit joiners");
    }
    let ca_pem = std::fs::read_to_string(utils::pki::mesh_ca_cert_path(&pki_dir()))
        .context("read mesh CA cert")?;
    let ca_pin = utils::pki::mesh_ca_pin(&ca_pem)?;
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
        // Durable, replicated forget-tombstone so a straggler that missed the
        // `mesh/peer-removed` notice cannot re-gossip the kicked peer back into the
        // mesh on the next roster tick (issue #232).
        if let Err(e) = pdb::write_forget_tombstone(conn, peer_id) {
            tracing::warn!("[mesh] kick tombstone for {peer_id} failed: {e:#}");
        }
        Ok(removed as u32)
    })?;

    Ok(MeshLeaveOutput {
        peer_id: peer_id.to_owned(),
        notify_result,
        rows_removed,
    })
}

#[allow(clippy::disallowed_types)] // mirrors MeshService::exec — peer-mesh wire payload
pub async fn exec(
    peer: &str,
    tool: &str,
    args: serde_json::Value,
    origin: crate::CallOrigin,
    correlation_id: Option<String>,
) -> Result<MeshExecDispatch> {
    exec_with(peer, tool, args, origin, correlation_id, true).await
}

#[allow(clippy::disallowed_types)]
pub async fn exec_with(
    peer: &str,
    tool: &str,
    args: serde_json::Value,
    origin: crate::CallOrigin,
    correlation_id: Option<String>,
    attach_ca_proof: bool,
) -> Result<MeshExecDispatch> {
    origin.signed_caller(tool)?;
    // "local" / "localhost" → loopback round-trip via the same /api/v1
    // path peers use. Lets the same code path validate the allowlist
    // without leaving the host.
    let is_local = matches!(peer.to_ascii_lowercase().as_str(), "local" | "localhost");

    // Build the ordered dial-target list up front (single "127.0.0.1" for the
    // loopback case, else the peer's full multi-channel address set) so we can
    // try each in turn — a peer reachable on tailscale_v4 but not lan_v4 (e.g.
    // behind an exit-node / subnet-route quirk) still connects instead of
    // failing on the single legacy `peer_addr`.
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

    // Track per-address health against the resolved peer_id so the winning
    // address sorts first next time and a dead one sinks (loopback is untracked).
    let r = crate::dialer::try_targets_tracked(peer_id.as_deref(), &targets, |addr| {
        let tool = tool.to_owned();
        let args = args.clone();
        let origin = origin.clone();
        let correlation_id = correlation_id.clone();
        async move {
            crate::exec_as_with(&addr, &tool, args, origin, correlation_id, attach_ca_proof).await
        }
    })
    .await?;
    Ok(MeshExecDispatch {
        peer: peer.to_owned(),
        tool: r.tool,
        result: r.result,
    })
}

/// Voluntary mesh exit: notify every paired peer we're leaving (best-effort
/// per peer), then drop all `mesh_peers` rows. Returns a
/// per-peer notify result so the operator can see who heard from us. PKI
/// material is left in place — call `system bootstrap` to fully reset.
/// Clear a stale `departed_at` flag for a peer on this host. Used to recover
/// from the 2026-05-28 kick/peer-leaving bug (and any future false-depart).
/// No network call — purely local row repair.
pub fn recover(peer_id: &str) -> Result<crate::MeshRecoverOutput> {
    let cleared = db::pool::with_pooled_or_open(|conn| pdb::unmark_peer_departed(conn, peer_id))?;
    Ok(crate::MeshRecoverOutput {
        peer_id: peer_id.to_owned(),
        cleared,
    })
}

pub fn unpin(peer_id: &str) -> Result<crate::MeshUnpinOutput> {
    let cleared = db::pool::with_pooled_or_open(|conn| pdb::unpin_peer_identity(conn, peer_id))?;
    Ok(crate::MeshUnpinOutput {
        id: peer_id.to_owned(),
        cleared,
    })
}

/// Mesh-wide forget: hard-delete a stale/orphan peer_id locally AND tell every
/// live member to drop it too. Unlike `kick` (targets one live peer) or
/// `recover` (purely local), forget fans a one-way `mesh/peer-forget` notice to
/// each reachable member so an orphaned identity (machine_id churn,
/// decommissioned host) disappears from the whole mesh, not just here.
pub async fn forget(peer_id: &str) -> Result<crate::MeshForgetOutput> {
    // Build dial targets for every recipient while the DB handle is live, then
    // release it before awaiting (Connection is not Sync — can't cross `.await`).
    let plans: Vec<(String, u16, Vec<String>)> = db::pool::with_pooled_or_open(|conn| {
        let members = pdb::list_peers(conn)?;
        Ok(members
            .iter()
            // Skip the target itself and any already-departed members.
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

    let rows_removed = db::pool::with_pooled_or_open(|conn| pdb::forget_peer(conn, peer_id))?;
    crate::peer_info::remove(peer_id);

    Ok(crate::MeshForgetOutput {
        peer_id: peer_id.to_owned(),
        rows_removed,
        notified,
    })
}

/// One-shot boot pass: fan a best-effort mesh-wide `system.mesh.delete` for every
/// identity THIS host has shed (a non-UUIDv7 → UUIDv7 migration, or a
/// wipe/nuke). Without it a re-minted host's old id lingers as an orphan row
/// in every peer's roster — the identity-churn residue that scrambled the
/// roster. Idempotent: each id is recorded on success so it's never
/// re-forgotten; a failed fan-out (peer offline at boot) is retried next boot.
/// The durable-tombstone hardening (suppress resurrection from an offline
/// straggler) is tracked separately.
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
        rows_removed: results.len() as u32,
        peers: results,
    })
}

/// Full host cert status: every mesh cert's rotation state plus the current
/// `secure` (Tier-2 secrets-storage) flag, in one read. The user-facing
/// surface for this is `system.certs.list`; this stays as mesh's in-process
/// accessor. No separate cert/secure round-trip.
pub fn status() -> Result<MeshCertStatusOutput> {
    let mut out = cert_status()?;
    out.secure = get_secure().unwrap_or(false);
    Ok(out)
}

/// File-only cert status (no DB). `secure` stays `false` — `status()`
/// layers the DB flag on top. Delegates to the hoisted `utils::pki` reader.
pub fn cert_status() -> Result<MeshCertStatusOutput> {
    Ok(utils::pki::mesh_cert_status(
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
    if nonce.is_empty() || !utils::pki::has_mesh_ca_key(pki) {
        return None;
    }
    utils::pki::sign_with_mesh_ca(pki, &ca_holder_message(binding, nonce)).ok()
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
    std::fs::read_to_string(utils::pki::mesh_ca_cert_path(pki))
        .is_ok_and(|ca_pem| proves_ca_with(&ca_pem, binding, nonce, proof))
}

pub(crate) const CA_PUSH_TTL_SECS: i64 = 120;

pub(crate) type CaPushAuth = utils::pki::BoundEnvelope;

pub(crate) fn ca_push_auth<T: serde::Serialize>(
    ca_key_pem: &str,
    method: &str,
    receiver: &str,
    sender: &str,
    payload: &T,
    now: i64,
) -> Result<CaPushAuth> {
    let signing = utils::pki::signing_key_from_pem(ca_key_pem)?;
    Ok(utils::pki::BoundEnvelope::sign(
        &signing,
        method,
        sender,
        receiver,
        &utils::id::new(),
        now + CA_PUSH_TTL_SECS,
        &serde_json::to_vec(payload)?,
    ))
}

pub(crate) fn verify_ca_push<'a, T: serde::Serialize>(
    pki: &std::path::Path,
    method: &str,
    receiver: &str,
    sender: &str,
    payload: &T,
    auth: Option<&'a CaPushAuth>,
    now: i64,
) -> Result<&'a CaPushAuth> {
    let Some(auth) = auth else {
        anyhow::bail!("{method} refused: the push carries no CA-possession proof");
    };
    anyhow::ensure!(
        auth.expires_at > now
            && auth.expires_at - now <= CA_PUSH_TTL_SECS + utils::pki::BOUND_ENVELOPE_SKEW_SECS,
        "{method} refused: the CA-possession proof is expired or not yet valid"
    );
    let ca_pem = std::fs::read_to_string(utils::pki::mesh_ca_cert_path(pki))
        .context("read this host's mesh CA cert")?;
    auth.verify(
        &utils::pki::mesh_ca_verifying_key(&ca_pem)?,
        method,
        sender,
        receiver,
        &serde_json::to_vec(payload)?,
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
        && utils::pki::verify_mesh_ca_signature(
            ca_cert_pem,
            &ca_holder_message(binding, nonce),
            proof,
        )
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

#[derive(Debug, Default, serde::Deserialize)]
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
    if !utils::pki::has_mesh_ca_key(pki) {
        db::pool::with_pooled_or_open(|conn| pdb::set_secure(conn, false))?;
        utils::pki::remove_mesh_ca_keys(pki)?;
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
    utils::pki::remove_mesh_ca_keys(pki)?;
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
    #[allow(clippy::disallowed_types)]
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

pub async fn accept_promotion(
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
            pdb::PromotionGrant {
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

/// Revoke member `target`'s secure grant in the registry. Run on a secure
/// member holding the mesh CA key; needs nothing from `target`, which is
/// excluded from CA rotations and key pushes from then on.
pub fn revoke_member(target: &str) -> Result<bool> {
    let pki = pki_dir();
    anyhow::ensure!(
        get_secure()? && utils::pki::has_mesh_ca_key(&pki),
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
    if !issuer_secure || !utils::pki::has_mesh_ca_key(pki) {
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
    grant.signature = utils::pki::sign_with_mesh_ca(pki, &promotion_message(target, &grant))?;
    Ok(grant)
}

pub(crate) fn promotion_refused(detail: &str) -> anyhow::Error {
    contract::OrcaError::forbidden(utils::refusal::deny("mesh.promote", detail)).into()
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
    let ca_pem = std::fs::read_to_string(utils::pki::mesh_ca_cert_path(pki))
        .map_err(|_| promotion_refused("no mesh CA cert on this member"))?;
    utils::pki::verify_mesh_ca_signature(
        &ca_pem,
        &promotion_message(own_id, grant),
        &grant.signature,
    )
    .map_err(|_| promotion_refused("signature not from the mesh CA"))?;
    Ok(grant)
}

/// Build the local-host row for `system.list`. Uses the in-process lifecycle
/// service so the synthetic local entry stays in lock-step with what every
/// remote peer would self-report via `system.runtime-spec`.
async fn local_peer_row() -> MeshPeerDto {
    let frontend = "embedded";
    let mode = utils::state::read().ok().flatten().map(|s| match s.mode {
        utils::state::DaemonMode::Daemon => "daemon".to_owned(),
        utils::state::DaemonMode::Parked => "parked".to_owned(),
        utils::state::DaemonMode::Dev => "dev".to_owned(),
    });
    let channel = read_channel_marker().map(|c| c.as_marker().to_owned());
    // Pin removed: hosts always track channel-latest. Always None.
    let pinned_to: Option<String> = None;
    // The local row must surface this host's REAL network identity, never
    // loopback: locality is a flag (`local: true`), it must not hide the
    // address (the same masking bug as hiding the id/version). Pull our own
    // autodetected addressing — the same rows remote peers publish — and prefer
    // the LAN IPv4 as the primary `addr`.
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
    // update-check is intentionally skipped for the local row: it requires
    // the secrets service to mint a GitHub token, and we don't want system.list
    // to fail (or hang on GitHub) when called before the daemon is fully
    // wired. Remote peers go through their own service registration so it's
    // available for them via the fanout path.
    MeshPeerDto {
        // The local row carries this host's real machine identity; `local: true`
        // (below) is what marks it as local — never mask the id to "local".
        peer_id: system::host_identity::machine_id().to_owned(),
        hostname: system::host_identity::display_hostname().to_owned(),
        addr,
        port: mesh_port(),
        last_seen_at: utils::time::now().unix_seconds(),
        trust_wire: Default::default(),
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
        system: Some(system::system_info_types::TopologyFacts::from(
            &*system::system_info::current_or_collect(),
        )),
        // The local row publishes our own bootstrap-pubkey fp so peers that
        // learn about us via roster-sync can pin it transitively (otherwise
        // every cross-host mesh/exec lands on "no pinned bootstrap key").
        pubkey_fp: utils::pki::load_or_init_bootstrap_key(&pki_dir())
            .ok()
            .map(|k| utils::pki::bootstrap_pubkey_fingerprint(&k.verifying_key())),
    }
}

/// Canonical peer-id for the local host. Mirrors the value the listener
/// publishes in its mTLS CN and on the wire (`<machine_id_short>`), so any
/// DB row matching this id is unambiguously a self-reference (e.g. mDNS
/// discovered us at our own LAN IP and stub'd us in via `ensure_peer_stub`).
#[must_use]
pub fn local_peer_id() -> String {
    system::host_identity::machine_id().to_owned()
}

/// Raw mesh membership from `mesh_peers` with the local flag set — NO on-demand
/// enrichment fan-out. Backs `system.list`, the thin membership read that mesh
/// address-propagation (roster_sync) uses so a 60s roster tick does not trigger
/// every peer's detail/update fan-out. `list_enriched` is the UI path; this is
/// the discovery path. Identity + addressing only; every observed/telemetry
/// field is left at its default (None).
pub async fn list_raw() -> Result<Vec<MeshPeerDto>> {
    let own_for_blocking = local_peer_id();
    let (mut members, saw_self) =
        tokio::task::spawn_blocking(move || -> Result<(Vec<MeshPeerDto>, bool)> {
            let peers = db::pool::Db::process().read(db::mesh::list_peer_summaries)?;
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
        .await??;
    // First-boot fallback: prepend the synthesized local row so the source's own
    // identity is represented (clients skip local=true rows on ingest anyway).
    if !saw_self {
        members.insert(0, local_peer_row().await);
    }
    Ok(members)
}

/// Thin mesh membership roster. Identity + addressing come from the cached
/// `mesh_peers` row (how we reach each host); reachability + version come from
/// the in-memory liveness cache the background refresher maintains
/// ([`spawn_liveness_refresher`]).
///
/// This read NEVER dials. The previous implementation fanned out one live
/// `mesh/ping` per remote peer INLINE, with a 5s per-dial timeout and no
/// concurrency bound, so the whole read blocked on the slowest/unreachable peer
/// — the 3+s `system.list`. Probing is now decoupled into the refresher; here we
/// serve whatever is cached and fresh (younger than [`peer_info::PING_TTL`]).
/// A peer with no fresh probe renders `reachable = None` (unknown), never a
/// blocking dial and never a stale mirror value. Topology facts and channel/pin
/// live on the enriched views (`system.list --snapshot`/`system.list --instances`), not this thin
/// roster. The LOCAL row is built locally from local sources.
pub async fn list_lite() -> Result<Vec<MeshPeerDto>> {
    let mut rows = list_raw().await?;
    for p in &mut rows {
        if p.local {
            // Local telemetry is fresh (built locally), but this roster is thin:
            // drop the topology facts — they ride the enriched views. Cheap
            // version/channel stay.
            p.system = None;
            continue;
        }
        // The cached `mesh_peers` row carries NO trustworthy telemetry — wipe
        // every telemetry field so a stale mirror value never leaks.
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
        // READ-ONLY, NO DIAL: serve reachability + version from the liveness
        // cache. Absent/expired => reachability unknown (`None`), sub-ms return.
        if let Some(live) = crate::peer_info::liveness_if_fresh(&p.peer_id) {
            p.reachable = Some(live.reachable);
            p.version = live.version;
            p.probe_error = live.probe_error;
        } else {
            p.reachable = None;
        }
    }
    Ok(rows)
}

/// Spawn the background liveness refresher. Probes every remote peer on an
/// interval with bounded concurrency and a tight per-dial timeout, storing each
/// result in the [`peer_info`] liveness cache. This is what decouples mesh
/// probing from the `system.list` read path so those reads stay
/// within the latency budget. Runs until the process exits.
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

/// One liveness-refresh pass: probe every remote peer with bounded concurrency
/// and a tight per-dial timeout, writing results into the liveness cache.
async fn refresh_liveness_once() -> Result<()> {
    /// Cap on simultaneous mesh dials so a large mesh can't fan out unbounded.
    const MAX_CONCURRENCY: usize = 8;
    /// Per-peer probe deadline — well under the roster budget and far below the
    /// 5s `mesh/ping` default, so one slow peer can't stall the pass.
    const PROBE_TIMEOUT: std::time::Duration = std::time::Duration::from_millis(750);
    /// Deadline for the heavier `system.detail` + `system.update` cache warm.
    /// Larger than the ping budget (these carry the host snapshot) but still
    /// bounded so a slow peer can't stall the pass.
    const WARM_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(2);

    let rows = list_raw().await?;
    let sem = std::sync::Arc::new(tokio::sync::Semaphore::new(MAX_CONCURRENCY));
    let mut tasks = Vec::new();
    for p in rows.into_iter().filter(|p| !p.local) {
        // A peer the shared reachability source of truth says not to dial
        // (backoff / dormant) is skipped this pass; carry its last-known liveness
        // forward so the roster still shows it (typically down) without churning a
        // 750ms dial every 10s. This is the fastest churn source against an
        // offline peer; the shared backoff widens it to at most one probe every
        // 15 min (or never, for a Wakeable peer) and collapses to every-pass on
        // recovery. Same authority replicate.pull and roster-sync honour.
        if !utils::reachability::should_dial(&p.peer_id, Instant::now()) {
            crate::peer_info::touch_liveness(&p.peer_id);
            continue;
        }
        let sem = sem.clone();
        let peer_id = p.peer_id.clone();
        tasks.push(tokio::spawn(async move {
            let _permit = match sem.acquire().await {
                Ok(permit) => permit,
                Err(_) => return,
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
            // Feed the shared reachability source of truth. The liveness refresher
            // is the canonical prober, so a down→up transition observed here fires
            // the catch-up hook (forced replicate sync + roster resync). Whichever
            // loop sees the transition first fires it; the hook runs on a detached
            // task, so this is not a re-entrant sync within the pass.
            if utils::reachability::record_probe(&peer_id, reachable, Instant::now())
                .became_reachable
            {
                utils::reachability::notify_reachable(&peer_id);
            }
            crate::peer_info::put_liveness(&peer_id, live);
            // Keep the write-through detail + update caches warm so the enriched
            // roster + topology reads (system.list --snapshot / system.list --instances /
            // network.topology_view) hit cache instead of dialing on the read
            // path. Only for reachable peers; best-effort, route-aware by peer_id.
            if reachable {
                let warm = crate::peer_info::revalidate_as_node(&peer_id);
                // Best-effort: a warm that times out leaves the last-good cache
                // entry in place for the next pass.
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

/// Assemble the enriched mesh member set. `mesh_peers` supplies identity +
/// addressing; every cross-host observed field (version, channel, update state,
/// OS snapshot, reachability) is fetched ON DEMAND from each active remote peer
/// via `peer_info` (short-TTL in-memory cache), fanned out in parallel. Nothing
/// is read from a mirror table — telemetry is not synced under the
/// data-classification law. The LOCAL row is built from local sources
/// (`local_peer_row`), never a self-RPC.
///
/// A per-peer fetch failure degrades that one peer (reachable=false, cross-host
/// fields left as-is/None) and never aborts the list.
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

    // Enrich active peers, preserving order. The local row is built locally; each
    // remote row fans out its on-demand fetches concurrently.
    let mut slots: Vec<Option<MeshPeerDto>> = (0..active.len()).map(|_| None).collect();
    let mut tasks = Vec::new();
    for (i, p) in active.into_iter().enumerate() {
        if p.local {
            slots[i] = Some(local_peer_row().await);
        } else {
            tasks.push(tokio::spawn(async move { (i, enrich_remote(p).await) }));
        }
    }
    for t in tasks {
        match t.await {
            Ok((i, dto)) => slots[i] = Some(dto),
            Err(e) => tracing::debug!("system.list enrich task join error: {e:#}"),
        }
    }

    let mut out: Vec<MeshPeerDto> = slots.into_iter().flatten().collect();
    out.extend(inactive);

    // First-boot fallback only — once mDNS / pairing populates mesh_peers the DB
    // row carries the canonical identity and this branch never fires again.
    if !saw_self {
        out.insert(0, local_peer_row().await);
    }

    // Derive `parent_peer_id` edges from TopologyClaim ↔ interface MAC matches
    // across the assembled peer set. Read-time only — no DB writes.
    crate::topology_infer::infer(&mut out);

    Ok(out)
}

async fn enrich_remote(mut p: MeshPeerDto) -> MeshPeerDto {
    let peer_id = p.peer_id.clone();
    if utils::reachability::is_asleep(&peer_id) {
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
        p.update_checked_secs = Some((now - u.checked_at).max(0) as u64);
    }
    p
}

/// Resolve a user-supplied peer selector (peer_id, hostname, or addr) to a
/// concrete dial address. Match is case-insensitive across all three fields;
/// departed peers are skipped. Ambiguity (e.g. two paired peers with the same
/// hostname) is rejected with a message listing the colliding peer_ids so the
/// caller can re-issue with the unambiguous form.
/// Legacy single-address projection over [`resolve_peer_row`]. Prod dispatch
/// now dials the full multi-channel target list, so this remains only as the
/// projection the resolution-behaviour unit tests assert against.
#[cfg(test)]
fn resolve_peer_addr(peers: &[pdb::PeerRow], input: &str) -> Result<String> {
    resolve_peer_row(peers, input).map(|p| p.peer_addr.clone())
}

/// Resolve a peer selector (peer_id / hostname / addr) to the single best
/// `PeerRow`. Callers that need the peer's full addressing (to build a
/// multi-channel dial-target list) use this; `resolve_peer_addr` is the
/// legacy single-address projection over it.
fn resolve_peer_row<'a>(peers: &'a [pdb::PeerRow], input: &str) -> Result<&'a pdb::PeerRow> {
    // A blank selector would match rows with a blank hostname or addr.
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
            // Multiple rows routinely describe the SAME physical peer: a
            // legacy `peer.`-prefixed id alongside the bare `machine_id_short`,
            // or a stale re-keyed identity next to the current one. All such
            // rows carry the same dial address. Collapse them — if every match
            // points at one address, pick the most recently seen row and dial
            // it. The mTLS handshake verifies identity by the peer's live
            // cert, so the redundant rows don't matter. Only
            // a genuine multi-host collision (one selector, distinct addresses)
            // stays ambiguous.
            let mut addrs: Vec<String> = many
                .iter()
                .map(|p| p.peer_addr.to_ascii_lowercase())
                .collect();
            addrs.sort();
            addrs.dedup();
            if addrs.len() == 1 {
                let best = many
                    .iter()
                    .max_by_key(|p| p.last_seen_at)
                    .expect("matches is non-empty in this arm");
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
        // row, same hostname, same dial address → collapse, don't bail.
        let peers = vec![
            peer_seen("019e7105-991", "node-12", "192.0.2.15", 100),
            peer_seen("019e7105-991", "node-12", "192.0.2.15", 90),
        ];
        assert_eq!(resolve_peer_addr(&peers, "node-12").unwrap(), "192.0.2.15");
    }

    #[test]
    fn multiple_stale_identities_one_address_collapse() {
        // insecure), all one address → resolves.
        let peers = vec![
            peer_seen("019e7105-683", "nas-12", "192.0.2.11", 100),
            peer_seen("dd7a73cda622", "nas-12", "192.0.2.11", 100),
            peer_seen("dd7a73cda622", "nas-12", "192.0.2.11", 100),
        ];
        assert_eq!(resolve_peer_addr(&peers, "nas-12").unwrap(), "192.0.2.11");
    }

    #[test]
    fn same_hostname_distinct_addresses_still_ambiguous() {
        // Two genuinely different hosts sharing a hostname must still be
        // rejected — collapse only applies when the address is unambiguous.
        let peers = vec![
            peer_seen("abc", "host-e", "10.0.0.1", 100),
            peer_seen("def", "host-e", "10.0.0.2", 100),
        ];
        let err = resolve_peer_addr(&peers, "host-e").unwrap_err();
        assert!(err.to_string().contains("ambiguous"), "got: {err}");
    }

    // ── resolve_peer_row best-row selection ──────────────────────────────────

    #[test]
    fn resolve_peer_row_addr_match_is_case_insensitive() {
        // Selector matching on peer_addr should be case-folded like the id and
        // hostname paths (IPv6 literals carry hex that can vary in case).
        let peers = vec![peer("abc", "host-e", "fe80::AB", false)];
        let row = resolve_peer_row(&peers, "FE80::ab").unwrap();
        assert_eq!(row.peer_id, "abc");
    }

    #[test]
    fn resolve_peer_row_collapse_prefers_the_most_recent() {
        // Same identity, same address, three rows: the most-recently-seen wins.
        let peers = vec![
            peer_seen("019e7105-991", "node-12", "192.0.2.15", 200),
            peer_seen("019e7105-991", "node-12", "192.0.2.15", 90),
            peer_seen("019e7105-991", "node-12", "192.0.2.15", 150),
        ];
        let row = resolve_peer_row(&peers, "node-12").unwrap();
        assert_eq!(row.last_seen_at, 200);
    }

    // ── serde shapes (assert on serialized strings, never Value) ──────────────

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
        // The field is serialized as `discovery_state`, NOT `state`, to avoid
        // colliding with MeshMember's `#[serde(tag = "state")]` discriminant.
        assert!(s.contains(r#""discovery_state":"unclaimed""#), "{s}");
        assert!(
            !s.contains(r#""state":"#),
            "must not emit bare `state`: {s}"
        );
        assert!(!s.contains("peer_id"), "None peer_id omitted: {s}");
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

    // ── db-backed read/guard paths (ephemeral, migrated SQLite) ───────────────

    fn tmp_db() -> tempfile::NamedTempFile {
        tempfile::NamedTempFile::new().unwrap()
    }

    // Ensure the process-global host identity is initialized before any test
    // that reaches `machine_id()` (local_peer_id / local row synthesis). The
    // underlying OnceCell means the first caller wins and the rest are no-ops,
    // so the value is stable across the whole test binary.
    fn ensure_host_identity() {
        static DIR: std::sync::OnceLock<tempfile::TempDir> = std::sync::OnceLock::new();
        let dir = DIR.get_or_init(|| tempfile::tempdir().unwrap());
        // First caller wins; a later `AlreadyInit` error is expected and fine.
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
            // Outbound offer must be excluded by the "in" filter.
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
            // First cancel removes the row; the second is a no-op.
            assert_eq!(cancel_offer("10.0.0.9", None).unwrap(), 1);
            assert_eq!(cancel_offer("10.0.0.9", None).unwrap(), 0);
        })
        .await;
    }

    #[tokio::test]
    async fn offer_errors_when_addr_not_in_discovery() {
        let tmp = tmp_db();
        db::with_db_path(tmp.path().to_path_buf(), async move {
            // Empty discovery table → the pre-dial lookup fails before any push.
            let err = match offer("203.0.113.9", None, None).await {
                Ok(_) => panic!("expected offer to fail on empty discovery table"),
                Err(e) => e,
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
        let tmp = tmp_db();
        db::with_db_path(tmp.path().to_path_buf(), async move {
            seed_shared_addr(&db::open_default().unwrap());
            assert!(offer("127.0.0.1", Some(1), Some("fp-b")).await.is_err());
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
            let err = match offer("127.0.0.1", Some(1), None).await {
                Ok(_) => panic!("expected an ambiguous addr to be refused"),
                Err(e) => e,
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
            // First recover clears the flag; the second finds nothing to clear.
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
        let _env = system::test_env::snapshot();
        let home = tempfile::tempdir().unwrap();
        let _home = system::test_env::pin_home(home.path());
        let tmp = tmp_db();
        db::with_db_path(tmp.path().to_path_buf(), async move {
            // Default is false on a fresh, migrated db.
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
        let _env = system::test_env::snapshot();
        let home = tempfile::tempdir().unwrap();
        let _home = system::test_env::pin_home(home.path());
        let tmp = tmp_db();
        db::with_db_path(tmp.path().to_path_buf(), async move {
            let pki = pki_dir();
            utils::pki::init_mesh_ca(&pki, "founder").unwrap();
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
            // No matching peer row → the guard returns before any network dial.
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
        utils::pki::init_mesh_ca(pki.path(), "holder").unwrap();
        let ca = std::fs::read_to_string(utils::pki::mesh_ca_cert_path(pki.path())).unwrap();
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
        utils::pki::init_mesh_ca(other.path(), "other").unwrap();
        let forged = ca_holder_proof(other.path(), "peer-x", &nonce);
        assert!(!proves_ca_with(&ca, "peer-x", &nonce, forged.as_deref()));
        let real = ca_holder_proof(pki.path(), "peer-x", &nonce);
        assert!(proves_ca_with(&ca, "peer-x", &nonce, real.as_deref()));
        assert!(!proves_ca_with(&ca, "peer-y", &nonce, real.as_deref()));
    }

    // ── reject_legacy_peer_cn ─────────────────────────────────────────────────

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
        // A leaf minted under a bare machine-id CN (rc.16+ convention) passes.
        let dir = tempfile::tempdir().unwrap();
        utils::pki::init_mesh_ca(dir.path(), "24647a14a251e863cdf8dcee692f2915").unwrap();
        let pem = std::fs::read_to_string(utils::pki::mesh_client_cert_path(dir.path())).unwrap();
        reject_legacy_peer_cn(&pem, "client").unwrap();
    }

    #[test]
    fn reject_legacy_peer_cn_rejects_peer_prefixed_cn() {
        // A leaf carrying the retired `peer.<id>` CN must be refused loudly.
        let dir = tempfile::tempdir().unwrap();
        utils::pki::init_mesh_ca(dir.path(), "peer.019e7105991").unwrap();
        let pem = std::fs::read_to_string(utils::pki::mesh_client_cert_path(dir.path())).unwrap();
        let err = reject_legacy_peer_cn(&pem, "server").unwrap_err();
        let msg = format!("{err:#}");
        assert!(msg.contains("legacy"), "got: {msg}");
        assert!(msg.contains("peer.019e7105991"), "got: {msg}");
    }

    // ── mutation handlers: empty / unknown-peer paths (no network dial) ────────

    #[tokio::test]
    async fn leave_peer_unknown_errors_before_dial() {
        let tmp = tmp_db();
        db::with_db_path(tmp.path().to_path_buf(), async move {
            let err = match leave_peer("nope").await {
                Ok(_) => panic!("expected leave_peer to fail for unknown peer"),
                Err(e) => e,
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
            // No members registered → nothing to fan out to, nothing to delete.
            let out = forget("ghost").await.unwrap();
            assert_eq!(out.peer_id, "ghost");
            assert_eq!(out.rows_removed, 0);
            assert!(out.notified.is_empty());
        })
        .await;
    }

    // ── found-peer mutation paths ─────────────────────────────────────────────
    //
    // These exercise the body of leave_peer / forget / leave_self PAST the
    // unknown-peer guard, including the best-effort notify fan-out. The peer's
    // dial address is loopback on a port with no listener, so `notify_targets`
    // fails with connection-refused IMMEDIATELY (no network timeout) and lands
    // in the `warn:` arm — then the local row-deletion / tombstone logic runs.
    // No real mesh PKI or live daemon is touched.

    fn seed_peer(conn: &rusqlite::Connection, id: &str) {
        // Loopback + an unused low port → connect refused instantly on dial.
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
            // Dial to a dead loopback port must have failed into the warn arm.
            assert!(
                out.notify_result.starts_with("warn:"),
                "expected best-effort warn, got: {}",
                out.notify_result
            );
            // The peer row is gone locally.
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
            // The one other member is a fan-out recipient (dial refused → warn).
            assert_eq!(out.notified.len(), 1);
            assert_eq!(out.notified[0].peer_id, member);
            assert!(
                out.notified[0].result.starts_with("warn:"),
                "got: {}",
                out.notified[0].result
            );
            // The target identity is hard-deleted; the member remains.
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
            // One result per paired peer; both dropped locally afterwards.
            assert_eq!(out.rows_removed, 2);
            assert_eq!(out.peers.len(), 2);
            let conn = db::open_default().unwrap();
            assert!(pdb::list_peers(&conn).unwrap().is_empty());
        })
        .await;
    }

    #[tokio::test]
    async fn retire_superseded_identities_is_noop_without_shed_ids() {
        // A test host has no superseded machine ids recorded, so this returns
        // early before any forget fan-out. Exercises the empty-guard branch.
        let tmp = tmp_db();
        db::with_db_path(tmp.path().to_path_buf(), async move {
            retire_superseded_identities().await;
        })
        .await;
    }

    // ── exec dispatch guard ───────────────────────────────────────────────────

    #[tokio::test]
    async fn exec_unknown_peer_errors_at_resolution_before_dial() {
        let tmp = tmp_db();
        db::with_db_path(tmp.path().to_path_buf(), async move {
            // Empty peer table → resolve_peer_row bails before any network dial.
            let err = match exec(
                "nope",
                "system.list",
                serde_json::json!({}),
                crate::CallOrigin::default(),
                None,
            )
            .await
            {
                Ok(_) => panic!("expected exec to fail for unknown peer"),
                Err(e) => e,
            };
            assert!(
                err.to_string()
                    .contains("no active paired peer matches 'nope'"),
                "got: {err}"
            );
        })
        .await;
    }

    // ── dial_targets fallback ─────────────────────────────────────────────────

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

    // ── local_peer_id ─────────────────────────────────────────────────────────

    #[test]
    fn local_peer_id_is_nonempty_and_stable() {
        ensure_host_identity();
        let a = local_peer_id();
        let b = local_peer_id();
        assert!(!a.is_empty(), "local peer id must not be empty");
        assert_eq!(a, b, "local peer id must be stable across calls");
    }

    // ── output DTO serde shapes ───────────────────────────────────────────────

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

    // ── cert-status output DTO shape ──────────────────────────────────────────

    #[test]
    fn cert_status_output_omits_none_cert_infos_and_keeps_version() {
        let out = MeshCertStatusOutput {
            founder: false,
            member: false,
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
        // Present Some field serializes; None cert infos are skipped.
        assert!(s.contains("leafServer"), "{s}");
        assert!(!s.contains("meshCa"), "None meshCa omitted: {s}");
        assert!(!s.contains("leafClient"), "None leafClient omitted: {s}");
    }

    // ── cert_status: file-only read, no db/network ────────────────────────────

    #[test]
    fn cert_status_reports_compiled_version_and_secure_false() {
        // cert_status only reads PKI files (absent on a test host → all cert
        // infos None) and hard-codes secure=false; it never touches the db.
        let out = cert_status().unwrap();
        let expected = utils::build_info::version();
        assert_eq!(out.version, expected, "version must be the compiled value");
        assert!(
            !out.secure,
            "cert_status always reports secure=false; status() layers the db flag on top"
        );
    }

    // ── status(): layers db secure over the file-only cert_status ────────

    #[tokio::test]
    async fn status_layers_db_secure_over_cert_status() {
        let tmp = tmp_db();
        db::with_db_path(tmp.path().to_path_buf(), async move {
            // cert_status() hard-codes secure=false; status() reads the db
            // flag and overrides it. Default db → false.
            let out = status().unwrap();
            assert!(!out.secure, "fresh db defaults secure=false");
            let expected = utils::build_info::version();
            assert_eq!(out.version, expected);
            // Flip the db flag; status() must now surface true.
            db::pool::with_pooled_or_open(|c| pdb::set_secure(c, true)).unwrap();
            assert!(
                status().unwrap().secure,
                "status() must layer the db secure flag on top of cert_status"
            );
        })
        .await;
    }

    // ── local_peer_row(): synthesized self row from local sources ─────────────

    #[tokio::test]
    async fn local_peer_row_carries_local_identity() {
        ensure_host_identity();
        let tmp = tmp_db();
        db::with_db_path(tmp.path().to_path_buf(), async move {
            // Built from local sources only — no peer table read, no dial.
            let me = local_peer_row().await;
            assert!(me.local, "the synthetic row is flagged local");
            assert_eq!(me.peer_id, local_peer_id(), "carries the real machine id");
            assert_eq!(me.hostname, system::host_identity::display_hostname());
            // A host reports itself active/reachable.
            assert_eq!(me.status, "active");
            assert_eq!(me.reachable, Some(true));
            assert_eq!(me.latency_ms, Some(0));
            assert_eq!(me.port, mesh_port());
            // Version is the compiled build version, never masked.
            let expected = utils::build_info::version();
            assert_eq!(me.version.as_deref(), Some(expected));
            // No addressing rows on a fresh db → addr falls back to loopback,
            // but the row is still present (locality is a flag, not a mask).
            assert!(!me.addr.is_empty(), "addr must never be empty");
        })
        .await;
    }

    // ── trust(): found-peer path warns on a dead dial, still flips local_secure ─

    // ── accept(): pre-dial guards (bad code / missing CA) ─────────────────────

    #[tokio::test]
    async fn accept_unknown_code_errors_before_any_dial() {
        let tmp = tmp_db();
        db::with_db_path(tmp.path().to_path_buf(), async move {
            // Empty offer table → find_pending_offer_by_code returns None.
            let err = match accept("WXYZ-0000").await {
                Ok(_) => panic!("expected accept to fail for an unknown code"),
                Err(e) => e,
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
            // Inbound offer keyed by the code's hash but with NO mesh CA cert.
            // accept() finds it, then bails on the missing CA before dialing.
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
            let err = match accept(code).await {
                Ok(_) => panic!("expected accept to fail without a mesh CA cert"),
                Err(e) => e,
            };
            assert!(
                err.to_string().contains("offer has no mesh CA cert"),
                "got: {err:#}"
            );
        })
        .await;
    }

    // ── cancel_offer: no-match / inbound-only scoping ─────────────────────────

    #[tokio::test]
    async fn cancel_offer_no_match_returns_zero() {
        let tmp = tmp_db();
        db::with_db_path(tmp.path().to_path_buf(), async move {
            // Nothing pinned to this addr → 0 rows removed, not an error.
            assert_eq!(cancel_offer("198.51.100.1", None).unwrap(), 0);
        })
        .await;
    }

    #[tokio::test]
    async fn cancel_offer_leaves_inbound_offers_untouched() {
        let tmp = tmp_db();
        db::with_db_path(tmp.path().to_path_buf(), async move {
            let conn = db::open_default().unwrap();
            // An INBOUND offer at this addr must NOT be cancelled — cancel_offer
            // only clears outbound rows.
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

    // ── pending / discover: read-mapping edge cases ───────────────────────────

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
            // A claimed discovery row carries a peer_id and is not invitable.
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

    // ── resolve_peer_row: distinct-address ambiguity lists all ids ────────────

    #[test]
    fn resolve_peer_row_distinct_addresses_bails_with_all_ids() {
        // Same selector, two genuinely different hosts (distinct addresses) →
        // the error must enumerate every colliding peer_id for disambiguation.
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

    // ── forget: departed members are excluded from the fan-out ────────────────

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
            // Only the LIVE member is a fan-out recipient; the departed one and
            // the target itself are excluded.
            assert_eq!(out.notified.len(), 1, "only the live member is notified");
            assert_eq!(out.notified[0].peer_id, live);
        })
        .await;
    }
}
