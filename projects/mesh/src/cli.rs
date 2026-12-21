// JSON-RPC envelopes are inherently opaque at the wire boundary; mirroring
// the allow in projects/sdk/rust/src/jsonrpc.rs.
#![allow(clippy::disallowed_types)]

//! CLI handlers for `orca mesh {discover,pending,accept,connect,offer,list,
//! leave}`. Init lives in main.rs. Host liveness is no longer
//! a mesh verb — it moved to the first-class `system.health` tool; the internal
//! `crate::mesh::ping` wire probe (route-health/dialer/fanout transport) stays.

use anyhow::{Context, Result, bail};
use db::ports::mesh_port;
use rustls::ClientConfig;
use rustls::pki_types::ServerName;
use std::sync::Arc;
use std::time::Duration;
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;
use utils::framing::{read_frame, write_frame};
use utils::jsonrpc::{Message, Request, Response};
use utils::pki::PeerRole;

use crate::pki_dir;
use db::mesh as pdb;

// ── mesh discover ─────────────────────────────────────────────────────────────

pub fn cmd_mesh_discover() -> Result<()> {
    let conn = db::open_default()?;
    let rows = pdb::list_discovery(&conn)?;
    if rows.is_empty() {
        println!("(no peers discovered yet — mDNS browse runs in the daemon; ensure it's up)");
        return Ok(());
    }
    println!(
        "{:<32} {:<16} {:<22} {:<10} can_invite",
        "pubkey_fp", "hostname", "addr:port", "state"
    );
    for r in rows {
        println!(
            "{:<32} {:<16} {:<22} {:<10} {}",
            r.pubkey_fp,
            r.hostname,
            format!("{}:{}", r.addr, r.port),
            r.state,
            r.can_invite
        );
    }
    Ok(())
}

// ── mesh pending ──────────────────────────────────────────────────────────────

pub fn cmd_mesh_pending() -> Result<()> {
    let conn = db::open_default()?;
    let rows = pdb::list_pending_offers(&conn, "in")?;
    if rows.is_empty() {
        println!(
            "(no pending offers — secure peers on the network will push offers automatically)"
        );
        return Ok(());
    }
    println!("Pending mesh-membership offers:");
    for r in rows {
        let id = r.inviter_peer_id.as_deref().unwrap_or("?");
        let mesh = r.mesh_id.as_deref().unwrap_or("?");
        println!(
            "  • from {} ({id}, mesh {mesh}) at {}:{} (fp {})",
            r.peer_hostname, r.peer_addr, r.peer_port, r.peer_pubkey_fp
        );
        println!(
            "    expires in {}s — run `orca mesh accept <code>` once you have the 6-char pairing code from the inviter",
            (r.expires_at - now_secs()).max(0)
        );
    }
    Ok(())
}

// ── mesh accept ───────────────────────────────────────────────────────────────

/// Result of looking up an inbound pending offer by pairing code. Lets the
/// CLI tell the user *why* an accept failed instead of dumping the same
/// "no offer matches that code" line for every failure mode (the symptom
/// flagged during the join-UX review).
#[derive(Debug)]
pub enum AcceptLookup {
    /// Live offer, ready to dial. Boxed to keep the enum lean — `PendingOffer`
    /// is ~240 bytes while the other variants are tiny.
    Active(Box<pdb::PendingOffer>),
    /// Code matched but the offer's TTL elapsed; `expired_secs_ago` is the
    /// gap from the offer's `expires_at` to `now`.
    Expired { expired_secs_ago: i64 },
    /// No row whose `code_hash` matches the typed code.
    NotFound,
}

#[must_use]
pub fn classify_accept_lookup(maybe_offer: Option<pdb::PendingOffer>, now: i64) -> AcceptLookup {
    match maybe_offer {
        None => AcceptLookup::NotFound,
        Some(o) if o.expires_at >= now => AcceptLookup::Active(Box::new(o)),
        Some(o) => AcceptLookup::Expired {
            expired_secs_ago: now - o.expires_at,
        },
    }
}

pub async fn cmd_mesh_accept(code: &str) -> Result<()> {
    let conn = db::open_default()?;
    let maybe = pdb::find_pending_offer_by_code_any_expiry(&conn, code)?;
    let offer = match classify_accept_lookup(maybe, now_secs()) {
        AcceptLookup::Active(o) => *o,
        AcceptLookup::NotFound => bail!(
            "pairing code not recognized — double-check the 6 chars the inviter showed (no matching offer on this host)"
        ),
        AcceptLookup::Expired { expired_secs_ago } => bail!(
            "this offer expired {expired_secs_ago}s ago — ask the inviter to push a fresh one (offer TTL is 600s)"
        ),
    };
    drop(conn);

    let pki_d = pki_dir();
    std::fs::create_dir_all(utils::pki::mesh_dir(&pki_d))?;
    let ca_pem = offer
        .mesh_ca_cert_pem
        .as_deref()
        .context("offer has no mesh CA cert")?;
    utils::pki::install_joined_mesh_ca(&pki_d, ca_pem)?;

    // Cert CN = stable machine_id (not the display hostname, which on macOS
    // mutates on mDNS conflicts and would force a re-issue on every flap).
    // `peer_cn` is the CN material that goes into the CSR + wire
    // `joiner_hostname`; `display_name` is the human label that lands in
    // `mesh_peers.peer_hostname` on the inviter side via the new
    // `joiner_display_name` wire field.
    let peer_cn = system::host_identity::machine_id().to_owned();
    let display_name = system::host_identity::display_hostname().to_owned();
    let (csr_client_pem, client_key_pem) = utils::pki::build_peer_csr(&peer_cn, PeerRole::Client)?;
    let (csr_server_pem, server_key_pem) = utils::pki::build_peer_csr(&peer_cn, PeerRole::Server)?;

    // Dial inviter's bootstrap SNI, pinned to the fp stored on the offer row.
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

    // Try each candidate address the inviter advertised (falling back to the
    // single stored addr for pre-candidate-addr offers), pinned to the
    // inviter's bootstrap fp. The pin is the security anchor: a candidate that
    // points at the wrong host fails the handshake and we move on, so re-pair
    // succeeds as long as ANY advertised address reaches the real inviter —
    // robust to the offer-push source IP being a tunnel address.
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
        match dial_bootstrap(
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
    struct Result_ {
        client_cert_pem: String,
        server_cert_pem: String,
        ca_cert_pem: String,
        inviter_peer_id: String,
        mesh_id: String,
    }
    let r: Result_ = serde_json::from_value(resp_value)?;

    // Persist signed certs alongside the locally-generated keys.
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

    let conn = db::open_default()?;
    pdb::set_secure(&conn, false)?;
    utils::pki::remove_mesh_ca_keys(&pki_d)?;
    pdb::set_mesh_id(&conn, &r.mesh_id)?;
    pdb::upsert_peer(
        &conn,
        pdb::PeerEndpoint {
            peer_id: &r.inviter_peer_id,
            hostname: &offer.peer_hostname,
            addr: &dialed_addr,
            port: offer.peer_port,
        },
        Some(&offer.peer_pubkey_fp),
        &r.ca_cert_pem,
    )?;
    // Same legacy `"unknown"` stub cleanup as the inviter side: drop the
    // pre-rc.25 row at this peer's addr so the host_status puller stops
    // chasing a peer_id that means nothing.
    pdb::cleanup_unknown_stub_at(&conn, &offer.peer_addr)?;
    pdb::delete_pending_offer(&conn, &offer.offer_id)?;
    drop(conn);

    println!(
        "✓ joined mesh {} via {} ({}, {}:{})",
        r.mesh_id, offer.peer_hostname, r.inviter_peer_id, offer.peer_addr, offer.peer_port
    );
    println!(
        "  tier: insecure — holds only its own plugins' secrets until a secure member promotes it."
    );
    Ok(())
}

// ── mesh connect (manual fallback when mDNS is blocked) ───────────────────────

/// Joiner-initiated bootstrap (`orca mesh connect` / `orca mesh join`). Dials the inviter's
/// bootstrap SNI with a TOFU verifier, sends a signed `mesh/request-offer`,
/// validates the inviter's pubkey echo against the captured TLS fp, and lands
/// the resulting offer as an inbound pending row so `orca mesh accept <code>` can
/// finish the handshake.
pub async fn cmd_mesh_connect(addr: &str, token: &str) -> Result<()> {
    cmd_mesh_join(addr, token).await
}

/// Thin CLI wrapper over [`mesh_join_core`]: joiner-initiated pairing that dials
/// the inviter directly (no mDNS) with an admin-issued join token and accepts.
/// Prints a human summary.
pub async fn cmd_mesh_join(addr: &str, token: &str) -> Result<()> {
    let out = mesh_join_core(addr, None, None, token).await?;
    println!(
        "✓ joined mesh {} via {} ({}, {}:{})",
        out.mesh_id, out.inviter_hostname, out.inviter_peer_id, out.inviter_addr, out.inviter_port
    );
    Ok(())
}

/// Recover this member when the mesh refuses it (lost bootstrap key, binding
/// lockout): drop its local membership, then re-join through `addr` with a
/// join token from a CA holder. Joining clears any forget-tombstone the holder
/// wrote for this member.
pub async fn rejoin(
    addr: &str,
    port_override: Option<u16>,
    token: &str,
) -> Result<crate::MeshAcceptOutput> {
    split_join_token(token)?;
    db::pool::with_pooled_or_open(pdb::wipe_mesh_membership)?;
    mesh_join_core(addr, port_override, None, token).await
}

/// Core joiner-initiated pairing. Dials the inviter's bootstrap SNI requiring the
/// mesh CA pinned by the join token, verifies the CA's attestation of the
/// inviter's bootstrap key, then sends a signed `mesh/request-offer` carrying the
/// token secret over a dial pinned to that key, lands the resulting offer as an inbound
/// pending row, and accepts via the offer-embedded code — returning the
/// established membership. Shared by the CLI wrapper and the `system.join` tool so
/// every surface pairs the same way. `port_override` wins over any port parsed
/// from `addr` and the mesh-port default.
pub async fn mesh_join_core(
    addr: &str,
    port_override: Option<u16>,
    expected_fp: Option<&str>,
    token: &str,
) -> Result<crate::MeshAcceptOutput> {
    let (secret, ca_pin) = split_join_token(token)?;
    let (host, parsed_port) = utils::pki::parse_peer_addr(addr, mesh_port())?;
    let port = port_override.unwrap_or(parsed_port);

    let pki_d = pki_dir();
    let signing = utils::pki::load_or_init_bootstrap_key(&pki_d)?;
    let joiner_fp = utils::pki::bootstrap_pubkey_fingerprint(&signing.verifying_key());
    let joiner_peer_id = system::host_identity::machine_id().to_owned();
    let joiner_hostname = system::host_identity::machine_id().to_owned();
    let joiner_display_name = system::host_identity::display_hostname().to_owned();

    let attest_env = utils::pki::sign_envelope(&signing, &serde_json::json!({}))?;
    let inviter_fp = attested_inviter_fp(&host, port, attest_env, ca_pin).await?;
    if let Some(expected) = expected_fp
        && inviter_fp != expected
    {
        bail!("inviter at {host}:{port} presented fp {inviter_fp}, expected {expected}");
    }

    #[derive(serde::Serialize)]
    struct RequestBody<'a> {
        joiner_peer_id: &'a str,
        joiner_hostname: &'a str,
        joiner_pubkey_fp: &'a str,
        joiner_display_name: &'a str,
        /// The joiner's mesh LISTEN port. The inviter can't learn it from the
        /// socket — `peer.port()` there is our ephemeral TCP source port — so
        /// reporting it is what makes us dialable afterwards.
        joiner_mesh_port: u16,
        join_token: &'a str,
    }
    let body = RequestBody {
        joiner_peer_id: &joiner_peer_id,
        joiner_hostname: &joiner_hostname,
        joiner_pubkey_fp: &joiner_fp,
        joiner_display_name: &joiner_display_name,
        joiner_mesh_port: mesh_port(),
        join_token: secret,
    };
    let env = utils::pki::sign_envelope(&signing, &body)?;

    let resp_value = dial_bootstrap(
        &host,
        port,
        &inviter_fp,
        "mesh/request-offer",
        serde_json::to_value(&env)?,
    )
    .await
    .context("mesh/request-offer")?;

    #[derive(serde::Deserialize)]
    struct Resp {
        inviter_pubkey_fp: String,
        inviter_peer_id: String,
        inviter_hostname: String,
        inviter_port: u16,
        mesh_ca_cert_pem: String,
        mesh_id: String,
        code_hash: String,
        expires_at: i64,
        #[serde(default)]
        inviter_display_name: Option<String>,
        #[serde(default)]
        code_hint: Option<String>,
        #[serde(default)]
        code_plain: Option<String>,
        #[serde(default)]
        inviter_addrs: Vec<String>,
    }
    let r: Resp = serde_json::from_value(resp_value)?;

    if inviter_fp != r.inviter_pubkey_fp {
        bail!(
            "inviter fp mismatch: TLS cert fp {inviter_fp} != signed response fp {} (possible MITM)",
            r.inviter_pubkey_fp
        );
    }
    if utils::pki::mesh_ca_pin(&r.mesh_ca_cert_pem)? != ca_pin {
        bail!("inviter offered a mesh CA that does not match the join token");
    }

    let label = r
        .inviter_display_name
        .clone()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| r.inviter_hostname.clone());

    let conn = db::open_default()?;
    let offer_id = utils::id::new();
    let ttl = r.expires_at - now_secs();
    if ttl <= 0 {
        bail!("inviter returned an already-expired offer (clock skew between hosts?)");
    }
    // Candidates for join-confirm: the inviter's self-advertised addresses,
    // then `host` — the address we just dialed to reach it (by definition
    // reachable). Deduped, order-preserving; each is tried pinned to the fp.
    let mut candidate_addrs: Vec<String> = Vec::new();
    for a in r
        .inviter_addrs
        .iter()
        .map(String::as_str)
        .chain([host.as_str()])
    {
        let a = a.trim();
        if !a.is_empty() && !candidate_addrs.iter().any(|c| c == a) {
            candidate_addrs.push(a.to_owned());
        }
    }
    pdb::insert_pending_offer(
        &conn,
        pdb::NewPendingOffer {
            offer_id: &offer_id,
            direction: "in",
            peer_pubkey_fp: &r.inviter_pubkey_fp,
            peer_hostname: &label,
            peer_addr: &host,
            peer_port: r.inviter_port,
            code_hash: &r.code_hash,
            mesh_ca_cert_pem: Some(&r.mesh_ca_cert_pem),
            inviter_peer_id: Some(&r.inviter_peer_id),
            mesh_id: Some(&r.mesh_id),
            ttl_secs: ttl,
            code_plain: r.code_plain.as_deref(),
            candidate_addrs: &candidate_addrs,
        },
    )?;

    println!(
        "✓ requested offer from {label} ({}, fp {})",
        r.inviter_peer_id, r.inviter_pubkey_fp
    );

    // The inviter only embeds `code_plain` after consuming our join token.
    if let Some(code) = r.code_plain.as_deref() {
        println!("  accepting via offer-embedded code…");
        return crate::exec::accept(code).await;
    }

    // No embedded code (legacy/out-of-band inviter). We can't complete the
    // join in one call — the operator must run `orca mesh accept <code>` with
    // the code printed on the inviter. Surface that as an error so callers
    // (CLI + tool) don't mistake a half-finished handshake for success.
    let hint = r
        .code_hint
        .as_deref()
        .map(|h| format!(" (code starts with {h})"))
        .unwrap_or_default();
    anyhow::bail!(
        "inviter did not embed a pairing code{hint}; run `orca mesh accept <code>` within {ttl}s \
         using the code shown on the inviter's CLI"
    );
}

// ── mesh offer (manual: push to a specific address) ───────────────────────────

/// Outcome of resolving a user-typed `host[:port]` to a known discovery row.
/// Manual offers need the joiner's pubkey fp for the pinned bootstrap dial;
/// we read it from the mDNS-populated discovery table rather than asking the
/// user to copy-paste a fp.
#[derive(Debug)]
pub enum OfferTargetResolution {
    Match(Box<pdb::DiscoveryRow>),
    NoMatch,
    /// Multiple discovery rows share the host (different ports / multi-homed).
    /// Caller prints the candidates so the user can re-run with `:port`.
    Ambiguous(Vec<pdb::DiscoveryRow>),
}

/// Pure resolver: given the typed `host[:port]` (already parsed via
/// `utils::pki::parse_peer_addr`) and the current discovery rows, find the
/// single row that matches by `addr` or `hostname`. Port narrows when
/// the user supplied an explicit one — without an explicit port the
/// `default_port_used` flag tells us to ignore port mismatches.
#[must_use]
pub fn resolve_offer_target(
    rows: &[pdb::DiscoveryRow],
    host: &str,
    port: u16,
    default_port_used: bool,
) -> OfferTargetResolution {
    let host_matches = |r: &pdb::DiscoveryRow| r.addr == host || r.hostname == host;
    let port_matches = |r: &pdb::DiscoveryRow| default_port_used || r.port == port;
    let hits: Vec<pdb::DiscoveryRow> = rows
        .iter()
        .filter(|r| host_matches(r) && port_matches(r))
        .cloned()
        .collect();
    match hits.len() {
        0 => OfferTargetResolution::NoMatch,
        1 => OfferTargetResolution::Match(Box::new(hits.into_iter().next().unwrap())),
        _ => OfferTargetResolution::Ambiguous(hits),
    }
}

/// Pure I/O side of pairing-as-inviter: discovery lookup → mint code → insert
/// outbound offer → push to joiner. Returns the resolved target + code so
/// callers (`cmd_mesh_offer`, `cmd_mesh_pair`) can choose to print and exit or
/// poll for completion.
pub async fn push_pairing_offer(addr: &str) -> Result<(pdb::DiscoveryRow, String)> {
    let default_port_used = !addr.contains(':');
    let (host, port) = utils::pki::parse_peer_addr(addr, mesh_port())?;

    let conn = db::open_default()?;
    if utils::pki::load_mesh_client(&pki_dir()).is_err() {
        bail!(
            "this host is not a mesh member yet — run `orca mesh init` (or accept an offer) before inviting peers"
        );
    }
    let discovery = pdb::list_discovery(&conn)?;
    let target = match resolve_offer_target(&discovery, &host, port, default_port_used) {
        OfferTargetResolution::Match(t) => *t,
        OfferTargetResolution::NoMatch => bail!(
            "no orca discovered at {host}{} — wait for `orca mesh discover` to see it on mDNS, \
             then retry (cross-subnet pairing is on the roadmap)",
            if default_port_used {
                String::new()
            } else {
                format!(":{port}")
            }
        ),
        OfferTargetResolution::Ambiguous(hits) => {
            let lines: Vec<String> = hits
                .iter()
                .map(|h| format!("  • {}:{} (fp {})", h.addr, h.port, h.pubkey_fp))
                .collect();
            bail!(
                "multiple discovered orcas match {host}; specify a port:\n{}",
                lines.join("\n")
            );
        }
    };

    let mesh_id = pdb::get_mesh_id(&conn)?.unwrap_or_else(|| "default".to_owned());
    if pdb::has_open_outbound_offer(&conn, &target.pubkey_fp)? {
        bail!(
            "an outbound offer to {} is already pending — wait for it to expire (~10 min) or \
             have the joiner accept it first",
            target.hostname
        );
    }

    let code = crate::scheduler::mint_pairing_code();
    let code_hash = pdb::hash_code(&code);
    let offer_id = utils::id::new();
    pdb::insert_pending_offer(
        &conn,
        pdb::NewPendingOffer {
            offer_id: &offer_id,
            direction: "out",
            peer_pubkey_fp: &target.pubkey_fp,
            peer_hostname: &target.hostname,
            peer_addr: &target.addr,
            peer_port: target.port,
            code_hash: &code_hash,
            mesh_ca_cert_pem: None,
            inviter_peer_id: None,
            mesh_id: None,
            ttl_secs: crate::scheduler::OFFER_TTL_SECS,
            code_plain: None,
            candidate_addrs: &[],
        },
    )?;
    drop(conn);

    crate::scheduler::push_offer(
        &target.hostname,
        &target.addr,
        target.port,
        &target.pubkey_fp,
        &code,
        &mesh_id,
    )
    .await
    .context("push offer to joiner failed")?;

    Ok((target, code))
}

pub async fn cmd_mesh_offer(addr: &str) -> Result<()> {
    let (target, code) = push_pairing_offer(addr).await?;
    println!(
        "✓ offered mesh membership to {} ({}:{})",
        target.hostname, target.addr, target.port
    );
    println!("  pairing code: {code}");
    println!(
        "  the joiner has {}s to run `orca mesh accept {code}`",
        crate::scheduler::OFFER_TTL_SECS
    );
    Ok(())
}

/// One-shot pairing flow for the inviter: push the offer, print the code, then
/// poll `mesh_peers` for the joiner's row to appear (which only happens after
/// the joiner runs `orca mesh accept <code>` or the orca web UI accepts it).
/// Exits as soon as the peer lands or the offer's TTL elapses.
pub async fn cmd_mesh_pair(addr: &str) -> Result<()> {
    let (target, code) = push_pairing_offer(addr).await?;
    println!(
        "✓ offered mesh membership to {} ({}:{})",
        target.hostname, target.addr, target.port
    );
    println!("  pairing code: {code}");
    println!(
        "  waiting up to {}s for the joiner to accept (`orca mesh accept {code}` on the other host, \
         or paste the code into the Orca UI)…",
        crate::scheduler::OFFER_TTL_SECS
    );

    let deadline =
        std::time::Instant::now() + Duration::from_secs(crate::scheduler::OFFER_TTL_SECS as u64);
    loop {
        if std::time::Instant::now() >= deadline {
            bail!(
                "timed out after {}s waiting for {} to accept; the code is still valid until expiry — \
                 retry `orca mesh pair {}` once the joiner is ready, or run `orca mesh accept {}` \
                 directly on the joiner.",
                crate::scheduler::OFFER_TTL_SECS,
                target.hostname,
                addr,
                code,
            );
        }
        tokio::time::sleep(Duration::from_secs(2)).await;
        let conn = db::open_default()?;
        let peers = pdb::list_peers(&conn)?;
        drop(conn);
        if let Some(p) = peers
            .iter()
            .find(|p| p.pubkey_fp.as_deref() == Some(target.pubkey_fp.as_str()))
        {
            println!(
                "✓ paired with {} ({}, {}:{})",
                p.peer_hostname, p.peer_id, p.peer_addr, p.peer_port
            );
            return Ok(());
        }
    }
}

// ── mesh list ─────────────────────────────────────────────────────────────────

pub fn cmd_mesh_list() -> Result<()> {
    let conn = db::open_default()?;
    let peers = pdb::list_peers(&conn)?;
    if peers.is_empty() {
        println!("(no mesh peers — run `orca mesh discover` to see what's on the LAN)");
        return Ok(());
    }
    println!(
        "{:<28} {:<16} {:<22} status",
        "peer_id", "hostname", "addr:port"
    );
    for p in peers {
        let status = if p.departed_at.is_some() {
            "DEPARTED"
        } else {
            "active"
        };
        println!(
            "{:<28} {:<16} {:<22} {}",
            p.peer_id,
            p.peer_hostname,
            format!("{}:{}", p.peer_addr, p.peer_port),
            status
        );
    }
    Ok(())
}

pub(crate) async fn peer_ca_holder_reply(
    peer: &pdb::PeerRow,
    nonce: &str,
) -> Result<crate::exec::CaHolderReply> {
    let reply = call_peer(
        &peer.peer_id,
        &peer.peer_addr,
        peer.peer_port,
        "mesh/has-ca-key",
        serde_json::json!({ "nonce": nonce }),
    )
    .await?;
    Ok(serde_json::from_value(reply)?)
}

async fn peer_holds_ca(peer: &pdb::PeerRow, ca_cert_pem: &str) -> Result<bool> {
    let nonce = utils::id::new();
    let reply = peer_ca_holder_reply(peer, &nonce).await?;
    Ok(crate::exec::proves_ca_with(
        ca_cert_pem,
        &peer.peer_id,
        &nonce,
        reply.proof.as_deref(),
    ))
}

/// Push the CA key to `peer`, the member this host just promoted. Never fans
/// out: who receives the key is decided by the promotion, not by any claim
/// the receiver makes.
async fn push_ca_key_to_promoted(peer: &pdb::PeerRow, grant_nonce: &str) -> Result<()> {
    let pki_d = pki_dir();
    if !utils::pki::has_mesh_ca_key(&pki_d) {
        return Ok(());
    }
    if !db::pool::with_pooled_or_open(db::mesh::get_secure)? {
        println!("  not pushing the CA key: this member is insecure");
        return Ok(());
    }
    anyhow::ensure!(
        db::pool::with_pooled_or_open(|conn| {
            Ok(crate::trust_registry::is_registered_secure(
                conn,
                &pki_d,
                &peer.peer_id,
            ))
        })?,
        "not pushing the CA key: {} is not granted on the secure registry",
        peer.peer_id
    );
    let ca_cert = std::fs::read_to_string(utils::pki::mesh_ca_cert_path(&pki_d))?;
    if peer_holds_ca(peer, &ca_cert).await? {
        return Ok(());
    }
    let (cert_pem, key_pem) = utils::pki::export_mesh_ca_keypair(&pki_d)?;
    let payload = crate::listener::CaKeyPayload {
        cert_pem,
        key_pem,
        grant_nonce: grant_nonce.to_owned(),
    };
    crate::clock_skew::with_clock_retry(&peer.peer_id, |now| {
        let params = crate::exec::ca_push_auth(
            &payload.key_pem,
            "mesh/push-ca-key",
            &peer.peer_id,
            system::host_identity::machine_id(),
            &payload,
            now,
        )
        .and_then(|auth| {
            Ok(serde_json::to_value(crate::listener::PushCaKeyParams {
                payload: payload.clone(),
                auth: Some(auth),
            })?)
        });
        async move {
            call_peer(
                &peer.peer_id,
                &peer.peer_addr,
                peer.peer_port,
                "mesh/push-ca-key",
                params?,
            )
            .await
        }
    })
    .await?;
    println!("✓ pushed CA key to {}", peer.peer_id);
    Ok(())
}

// ── mesh cert-status ──────────────────────────────────────────────────────────

pub fn cmd_mesh_cert_status() -> Result<()> {
    let pki_d = pki_dir();
    if !utils::pki::mesh_ca_cert_path(&pki_d).exists() {
        println!("(not a mesh member — no mesh certs to report)");
        return Ok(());
    }
    let ca_pem = std::fs::read_to_string(utils::pki::mesh_ca_cert_path(&pki_d))?;
    let server_pem = std::fs::read_to_string(utils::pki::mesh_server_cert_path(&pki_d)).ok();
    let client_pem = std::fs::read_to_string(utils::pki::mesh_client_cert_path(&pki_d)).ok();
    let bootstrap_pem = std::fs::read_to_string(utils::pki::bootstrap_cert_path(&pki_d)).ok();

    println!("{:<22} {:>14}  rotation", "cert", "days remaining");
    print_cert_row(
        "mesh CA",
        &ca_pem,
        utils::pki::PEER_REFRESH_THRESHOLD_DAYS * 6,
    );
    if let Some(p) = server_pem {
        print_cert_row("mesh server", &p, utils::pki::PEER_REFRESH_THRESHOLD_DAYS);
    }
    if let Some(p) = client_pem {
        print_cert_row("mesh client", &p, utils::pki::PEER_REFRESH_THRESHOLD_DAYS);
    }
    if let Some(p) = bootstrap_pem {
        // Bootstrap is long-lived; no auto-rotation. Show ample threshold.
        print_cert_row("bootstrap TLS", &p, 30);
    }
    println!(
        "\nLeaf certs auto-rotate when days remaining ≤ {} (daily check).",
        utils::pki::PEER_REFRESH_THRESHOLD_DAYS
    );
    Ok(())
}

fn print_cert_row(label: &str, pem: &str, threshold_days: i64) {
    match utils::pki::cert_days_remaining(pem) {
        Ok(days) => {
            let status = if days <= 0 {
                "EXPIRED"
            } else if days <= threshold_days {
                "due"
            } else {
                "ok"
            };
            println!("{label:<22} {days:>14}  {status}");
        }
        Err(e) => println!("{label:<22} {:>14}  parse-error: {e}", "?"),
    }
}

// ── mesh ca-rotate ────────────────────────────────────────────────────────────

pub async fn cmd_mesh_ca_rotate(overlap_days: i64) -> Result<()> {
    anyhow::ensure!(
        (1..=90).contains(&overlap_days),
        "overlap-days must be between 1 and 90"
    );
    let pki_d = pki_dir();
    anyhow::ensure!(
        utils::pki::has_mesh_ca_key(&pki_d),
        "this host does not have the mesh CA key — cannot rotate"
    );

    let conn = db::open_default()?;
    crate::trust_registry::ensure_self_registered(
        &conn,
        &pki_d,
        system::host_identity::machine_id(),
    )?;
    let candidates: Vec<pdb::PeerRow> = pdb::list_peers(&conn)?
        .into_iter()
        .filter(|p| p.departed_at.is_none())
        .collect();
    let old_cert = std::fs::read_to_string(utils::pki::mesh_ca_cert_path(&pki_d))?;
    let recipients = ca_state_recipients(&conn, &pki_d, candidates, |p| {
        let (p, cert) = (p.clone(), old_cert.clone());
        async move { peer_holds_ca(&p, &cert).await.unwrap_or(false) }
    })
    .await;

    utils::pki::rotate_mesh_ca(&pki_d)?;
    crate::trust_registry::resign_all(&conn, &pki_d)?;
    let expires_at = now_secs() + overlap_days * 86_400;

    pdb::set_ca_previous_expires_at(&conn, Some(expires_at))?;

    // Reissue our own peer certs immediately under the new CA so we present
    // current-CA-signed material to peers as soon as possible.
    // CN is the stable machine_id (see mesh accept).
    let host = system::host_identity::machine_id().to_owned();
    utils::pki::reissue_mesh_server_cert(&pki_d, &host)?;
    utils::pki::reissue_mesh_client_cert(&pki_d, &host)?;

    println!("✓ rotated mesh CA");
    println!(
        "  previous CA stays trusted until {} ({}d overlap)",
        utils::time::Timestamp::from_unix_seconds(expires_at)
            .map_or_else(|| expires_at.to_string(), |d| d.to_rfc3339()),
        overlap_days
    );

    if !db::mesh::get_secure(&conn)? {
        println!("  not replicating CA state: this member is insecure");
        return Ok(());
    }
    let prev_key = std::fs::read_to_string(utils::pki::mesh_ca_previous_key_path(&pki_d))?;
    let payload = crate::listener::CaStatePayload {
        current_cert_pem: std::fs::read_to_string(utils::pki::mesh_ca_cert_path(&pki_d))?,
        current_key_pem: std::fs::read_to_string(utils::pki::mesh_ca_key_path(&pki_d))?,
        previous_cert_pem: Some(std::fs::read_to_string(
            utils::pki::mesh_ca_previous_cert_path(&pki_d),
        )?),
        previous_key_pem: Some(prev_key.clone()),
        previous_expires_at: Some(expires_at),
    };
    for p in recipients {
        match push_ca_state(&p, &payload, &prev_key).await {
            Ok(()) => println!("  ✓ replicated CA state to {}", p.peer_id),
            Err(e) => println!("  ! could not replicate to {} ({e})", p.peer_id),
        }
    }
    println!("Peer leaf certs auto-refresh on their next rotation tick (≤7d threshold).");
    Ok(())
}

/// Members that receive rotated CA state: on the secure registry, not
/// revoked, and proving now that they hold the outgoing CA key.
async fn ca_state_recipients<F, Fut>(
    conn: &rusqlite::Connection,
    pki: &std::path::Path,
    peers: Vec<pdb::PeerRow>,
    mut proves_holder: F,
) -> Vec<pdb::PeerRow>
where
    F: FnMut(&pdb::PeerRow) -> Fut,
    Fut: Future<Output = bool>,
{
    let mut out = Vec::new();
    for p in peers {
        if !crate::trust_registry::is_registered_secure(conn, pki, &p.peer_id) {
            continue;
        }
        let proved = proves_holder(&p).await;
        if crate::trust_registry::may_receive_ca_material(conn, pki, &p.peer_id, proved) {
            out.push(p);
        }
    }
    out
}

async fn push_ca_state(
    peer: &pdb::PeerRow,
    payload: &crate::listener::CaStatePayload,
    signer_key_pem: &str,
) -> Result<()> {
    crate::clock_skew::with_clock_retry(&peer.peer_id, |now| {
        let params = crate::exec::ca_push_auth(
            signer_key_pem,
            "mesh/push-ca-state",
            &peer.peer_id,
            system::host_identity::machine_id(),
            payload,
            now,
        )
        .and_then(|auth| {
            Ok(serde_json::to_value(crate::listener::PushCaStateParams {
                payload: payload.clone(),
                auth: Some(auth),
            })?)
        });
        async move {
            call_peer(
                &peer.peer_id,
                &peer.peer_addr,
                peer.peer_port,
                "mesh/push-ca-state",
                params?,
            )
            .await
        }
    })
    .await?;
    Ok(())
}

// ── mesh leave ────────────────────────────────────────────────────────────────

pub async fn cmd_mesh_leave(wipe_secrets: bool, wipe_all: bool) -> Result<()> {
    let conn = db::open_default()?;
    let peers = pdb::list_peers(&conn)?;

    // Best-effort: notify peers we're leaving. Fire-and-forget per peer.
    for p in &peers {
        if p.departed_at.is_some() {
            continue;
        }
        if let Err(e) = call_peer(
            &p.peer_id,
            &p.peer_addr,
            p.peer_port,
            "mesh/peer-leaving",
            serde_json::json!({}),
        )
        .await
        {
            println!("  warning: could not notify {} ({e})", p.peer_id);
        }
    }

    // Local wipe of mesh membership state.
    pdb::wipe_mesh_membership(&conn)?;

    // Optional secret/data wipes.
    if wipe_secrets || wipe_all {
        conn.execute("DELETE FROM secrets", [])?;
        println!("✓ wiped secrets table");
    }
    if wipe_all {
        for tbl in [
            "plugin_data",
            "plugin_credentials",
            "oauth_tokens",
            "profile_credentials",
        ] {
            _ = conn.execute(&format!("DELETE FROM {tbl}"), []);
        }
        println!("✓ wiped plugin_data, plugin_credentials, oauth_tokens, profile_credentials");
    }

    // Remove mesh PKI material. Bootstrap key stays (host identity persists
    // across mesh re-joins).
    let pki_d = pki_dir();
    let mesh = utils::pki::mesh_dir(&pki_d);
    if mesh.exists() {
        _ = std::fs::remove_dir_all(&mesh);
        println!("✓ removed mesh PKI material at {}", mesh.display());
    }

    println!("✓ left the mesh. This host can re-join via auto-discovery.");
    Ok(())
}

// ── helpers ──────────────────────────────────────────────────────────────────

use utils::time::now_secs_since_epoch as now_secs;

/// Caps a whole dial (connect, TLS handshake, request, response). The per-step
/// timeouts leave the handshake unbounded, so a peer that accepts TCP and then
/// stalls would otherwise hold the caller forever.
const DIAL_EXCHANGE_TIMEOUT: Duration = Duration::from_secs(30);

/// Dial a paired peer with our mesh client cert. Used by post-join methods
/// (has-ca-key, push-ca-key, peer-leaving).
pub async fn call_mesh_method_pub(
    host: &str,
    port: u16,
    method: &str,
    params: serde_json::Value,
) -> Result<serde_json::Value> {
    call_mesh_method(host, port, method, params).await
}

/// [`call_mesh_method`] for a known peer: refuses a listener that answers as
/// another system before any request is written.
async fn call_peer(
    peer_id: &str,
    host: &str,
    port: u16,
    method: &str,
    params: serde_json::Value,
) -> Result<serde_json::Value> {
    crate::DIAL_PEER
        .scope(
            peer_id.to_owned(),
            call_mesh_method(host, port, method, params),
        )
        .await
}

pub async fn dial_bootstrap_pub(
    host: &str,
    port: u16,
    pinned_fp: &str,
    method: &str,
    params: serde_json::Value,
) -> Result<serde_json::Value> {
    dial_bootstrap(host, port, pinned_fp, method, params).await
}

pub async fn push_ca_key_to_promoted_member(peer: &pdb::PeerRow, grant_nonce: &str) -> Result<()> {
    push_ca_key_to_promoted(peer, grant_nonce).await
}

async fn call_mesh_method(
    host: &str,
    port: u16,
    method: &str,
    params: serde_json::Value,
) -> Result<serde_json::Value> {
    let pki_d = pki_dir();
    let bundle = utils::pki::load_mesh_client(&pki_d)
        .context("load mesh client bundle (this host is not a mesh member)")?;
    let (chain, key) = utils::pki::parse_cert_and_key(&bundle.cert_pem, &bundle.key_pem)?;
    let roots = utils::pki::ca_root_store(&bundle.ca_cert_pem)?;
    let client_config = ClientConfig::builder()
        .with_root_certificates(roots)
        .with_client_auth_cert(chain, key)?;
    dial_mesh_mtls(host, port, client_config, method, params).await
}

async fn dial_mesh_mtls(
    host: &str,
    port: u16,
    client_config: ClientConfig,
    method: &str,
    params: serde_json::Value,
) -> Result<serde_json::Value> {
    let connector = TlsConnector::from(Arc::new(client_config));
    let target = format!("{host}:{port}");
    let exchange = async {
        let tcp = TcpStream::connect(&target)
            .await
            .with_context(|| format!("connect {target}"))?;
        let sni = ServerName::try_from(utils::pki::MESH_SERVER_SAN)?.to_owned();
        let mut tls = connector.connect(sni, tcp).await.context("TLS handshake")?;
        crate::verify_dialled_peer(host, &tls).await?;
        write_frame(
            &mut tls,
            &serde_json::to_vec(&Request::new(1, method, Some(params)))?,
        )
        .await?;
        let raw = tokio::time::timeout(Duration::from_secs(15), read_frame(&mut tls))
            .await
            .context("response timed out")??;
        parse_resp(&raw)
    };
    tokio::time::timeout(DIAL_EXCHANGE_TIMEOUT, exchange)
        .await
        .with_context(|| format!("mesh exchange with {target} timed out"))?
}

pub fn resolve_join_token(arg: Option<&str>) -> Result<String> {
    resolve_join_token_from(
        arg,
        std::env::var("ORCA_JOIN_TOKEN").ok(),
        std::io::stdin().lock(),
    )
}

fn resolve_join_token_from(
    arg: Option<&str>,
    env: Option<String>,
    mut stdin: impl std::io::BufRead,
) -> Result<String> {
    let token = match arg {
        Some("-") => {
            let mut line = String::new();
            stdin
                .read_line(&mut line)
                .context("read join token from stdin")?;
            line
        }
        Some(t) => t.to_owned(),
        None => env.unwrap_or_default(),
    };
    let token = token.trim().to_owned();
    if token.is_empty() {
        bail!(
            "joining requires a join token — run `orca mesh token` on an admin host of the mesh, then pass `--token <token>`, `--token -` (stdin), or set ORCA_JOIN_TOKEN"
        );
    }
    Ok(token)
}

fn split_join_token(token: &str) -> Result<(&str, &str)> {
    let token = token.trim();
    if token.is_empty() {
        bail!(
            "joining requires a join token — run `orca mesh token` on an admin host of the mesh, then pass `--token <token>`"
        );
    }
    match token.rsplit_once('.') {
        Some((secret, pin))
            if !secret.is_empty()
                && pin.len() == 64
                && pin.bytes().all(|b| b.is_ascii_hexdigit()) =>
        {
            Ok((secret, pin))
        }
        _ => bail!(
            "malformed join token — expected `<secret>.<mesh CA sha256>` from `orca mesh token`"
        ),
    }
}

async fn attested_inviter_fp(
    host: &str,
    port: u16,
    env: utils::pki::SignedEnvelope,
    ca_pin: &str,
) -> Result<String> {
    let captured: Arc<std::sync::Mutex<Option<String>>> = Arc::new(std::sync::Mutex::new(None));
    let verifier =
        utils::pki::ca_pinned_capturing_bootstrap_verifier(captured.clone(), ca_pin.to_owned());
    let value = dial_bootstrap_with(
        host,
        port,
        verifier,
        crate::bootstrap::MESH_CA_ATTEST_METHOD,
        serde_json::to_value(&env)?,
    )
    .await?;
    let attest: crate::bootstrap::CaAttestResult = serde_json::from_value(value)?;
    if utils::pki::mesh_ca_pin(&attest.mesh_ca_cert_pem)? != ca_pin {
        bail!("inviter's mesh CA does not match the join token");
    }
    let fp = captured
        .lock()
        .ok()
        .and_then(|g| g.clone())
        .context("TLS verifier did not capture a server cert fp")?;
    utils::pki::verify_bootstrap_attestation(
        &attest.mesh_ca_cert_pem,
        &fp,
        &attest.attestation_b64,
    )?;
    Ok(fp)
}

/// Dial a peer over the bootstrap SNI with a pinned pubkey. Used by `mesh
/// accept` (join-confirm) and by the operator offer push.
async fn dial_bootstrap(
    host: &str,
    port: u16,
    pinned_fp: &str,
    method: &str,
    params: serde_json::Value,
) -> Result<serde_json::Value> {
    let verifier = utils::pki::pinned_bootstrap_verifier(pinned_fp.to_owned());
    dial_bootstrap_with(host, port, verifier, method, params).await
}

async fn dial_bootstrap_with(
    host: &str,
    port: u16,
    verifier: Arc<dyn rustls::client::danger::ServerCertVerifier>,
    method: &str,
    params: serde_json::Value,
) -> Result<serde_json::Value> {
    let client_config = ClientConfig::builder()
        .dangerous()
        .with_custom_certificate_verifier(verifier)
        .with_no_client_auth();
    let connector = TlsConnector::from(Arc::new(client_config));
    let target = format!("{host}:{port}");
    let exchange = async {
        let tcp = tokio::time::timeout(Duration::from_secs(5), TcpStream::connect(&target))
            .await
            .with_context(|| format!("connect {target} timed out"))?
            .with_context(|| format!("connect {target}"))?;
        let sni = ServerName::try_from(utils::pki::MESH_BOOTSTRAP_SAN)?.to_owned();
        let mut tls = connector
            .connect(sni, tcp)
            .await
            .context("bootstrap TLS handshake (pubkey pin mismatch?)")?;
        write_frame(
            &mut tls,
            &serde_json::to_vec(&Request::new(1, method, Some(params)))?,
        )
        .await?;
        let raw = tokio::time::timeout(Duration::from_secs(15), read_frame(&mut tls))
            .await
            .context("response timed out")??;
        parse_resp(&raw)
    };
    tokio::time::timeout(DIAL_EXCHANGE_TIMEOUT, exchange)
        .await
        .with_context(|| format!("bootstrap exchange with {target} timed out"))?
}

fn parse_resp(raw: &[u8]) -> Result<serde_json::Value> {
    let msg: Message = serde_json::from_slice(raw)?;
    let resp: Response = match msg {
        Message::Response(r) => r,
        _ => bail!("unexpected message type"),
    };
    if let Some(err) = resp.error {
        bail!("peer returned error: {}", err.message);
    }
    resp.result.context("response had no result")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_offer(expires_at: i64) -> pdb::PendingOffer {
        pdb::PendingOffer {
            offer_id: "o1".into(),
            direction: "in".into(),
            peer_pubkey_fp: "fp".into(),
            peer_hostname: "host-g".into(),
            peer_addr: "10.0.0.1".into(),
            peer_port: 12002,
            code_hash: "h".into(),
            mesh_ca_cert_pem: None,
            inviter_peer_id: None,
            mesh_id: None,
            expires_at,
            created_at: 0,
            code_plain: None,
            candidate_addrs: Vec::new(),
        }
    }

    fn mk_disc(addr: &str, hostname: &str, port: u16, fp: &str) -> pdb::DiscoveryRow {
        pdb::DiscoveryRow {
            pubkey_fp: fp.into(),
            peer_id: None,
            hostname: hostname.into(),
            addr: addr.into(),
            port,
            state: "unclaimed".into(),
            can_invite: true,
            first_seen_at: 0,
            last_seen_at: 0,
        }
    }

    #[test]
    fn resolve_no_match_when_unknown_host() {
        let rows = vec![mk_disc("10.0.0.5", "host-g", 12002, "fp1")];
        let got = resolve_offer_target(&rows, "host-h", 12002, true);
        assert!(matches!(got, OfferTargetResolution::NoMatch));
    }

    #[test]
    fn resolve_matches_by_addr() {
        let rows = vec![mk_disc("10.0.0.5", "host-g", 12002, "fp1")];
        let got = resolve_offer_target(&rows, "10.0.0.5", 12002, true);
        assert!(matches!(got, OfferTargetResolution::Match(r) if r.pubkey_fp == "fp1"));
    }

    #[test]
    fn resolve_matches_by_hostname() {
        let rows = vec![mk_disc("10.0.0.5", "host-g", 12002, "fp1")];
        let got = resolve_offer_target(&rows, "host-g", 12002, true);
        assert!(matches!(got, OfferTargetResolution::Match(_)));
    }

    #[test]
    fn resolve_ambiguous_when_multihomed_default_port() {
        let rows = vec![
            mk_disc("10.0.0.5", "host-g", 12002, "fp1"),
            mk_disc("10.0.0.5", "host-g", 12003, "fp2"),
        ];
        let got = resolve_offer_target(&rows, "host-g", 12002, /* default */ true);
        match got {
            OfferTargetResolution::Ambiguous(hits) => assert_eq!(hits.len(), 2),
            other => panic!("expected Ambiguous, got {other:?}"),
        }
    }

    #[test]
    fn resolve_explicit_port_disambiguates() {
        let rows = vec![
            mk_disc("10.0.0.5", "host-g", 12002, "fp1"),
            mk_disc("10.0.0.5", "host-g", 12003, "fp2"),
        ];
        let got = resolve_offer_target(&rows, "host-g", 12003, /* explicit */ false);
        assert!(matches!(got, OfferTargetResolution::Match(r) if r.pubkey_fp == "fp2"));
    }

    #[test]
    fn classify_not_found_when_none() {
        assert!(matches!(
            classify_accept_lookup(None, 1_000),
            AcceptLookup::NotFound
        ));
    }

    #[test]
    fn classify_active_when_within_ttl() {
        let o = mk_offer(1_500);
        let got = classify_accept_lookup(Some(o), 1_000);
        assert!(matches!(got, AcceptLookup::Active(p) if p.offer_id == "o1"));
    }

    #[test]
    fn classify_active_at_exact_boundary() {
        // expires_at == now should still count as active (>= in SQL query too).
        let o = mk_offer(1_000);
        let got = classify_accept_lookup(Some(o), 1_000);
        assert!(matches!(got, AcceptLookup::Active(_)));
    }

    #[test]
    fn classify_expired_reports_seconds_ago() {
        let o = mk_offer(900);
        let got = classify_accept_lookup(Some(o), 1_042);
        assert!(matches!(
            got,
            AcceptLookup::Expired {
                expired_secs_ago: 142
            }
        ));
    }

    #[test]
    fn classify_expired_one_second_past() {
        // now is exactly one second past expiry → Expired { 1 }, not Active.
        let o = mk_offer(1_000);
        let got = classify_accept_lookup(Some(o), 1_001);
        assert!(matches!(
            got,
            AcceptLookup::Expired {
                expired_secs_ago: 1
            }
        ));
    }

    #[test]
    fn classify_active_preserves_offer_fields() {
        // The boxed offer must round-trip untouched so `cmd_mesh_accept` can
        // dial the peer it names.
        let o = mk_offer(5_000);
        match classify_accept_lookup(Some(o), 1_000) {
            AcceptLookup::Active(p) => {
                assert_eq!(p.peer_addr, "10.0.0.1");
                assert_eq!(p.peer_port, 12002);
                assert_eq!(p.peer_hostname, "host-g");
            }
            other => panic!("expected Active, got {other:?}"),
        }
    }

    // ── resolve_offer_target additional cases ────────────────────────────────

    #[test]
    fn resolve_no_match_when_explicit_port_differs() {
        // Explicit port (default_port_used = false) must exclude rows whose
        // port differs, even when host matches.
        let rows = vec![mk_disc("10.0.0.5", "host-g", 12002, "fp1")];
        let got = resolve_offer_target(&rows, "host-g", 12099, false);
        assert!(matches!(got, OfferTargetResolution::NoMatch));
    }

    #[test]
    fn resolve_match_when_default_port_ignores_port_mismatch() {
        // default_port_used = true → port is ignored, single host row matches.
        let rows = vec![mk_disc("10.0.0.5", "host-g", 12002, "fp1")];
        let got = resolve_offer_target(&rows, "host-g", 99, true);
        assert!(matches!(got, OfferTargetResolution::Match(r) if r.pubkey_fp == "fp1"));
    }

    #[test]
    fn resolve_no_match_on_empty_discovery() {
        let got = resolve_offer_target(&[], "host-g", 12002, true);
        assert!(matches!(got, OfferTargetResolution::NoMatch));
    }

    #[test]
    fn resolve_explicit_port_from_ambiguous_addr_matches_one() {
        // Two multi-homed rows on the same addr; explicit port selects exactly one.
        let rows = vec![
            mk_disc("10.0.0.5", "host-g", 12002, "fp1"),
            mk_disc("10.0.0.5", "host-h", 12003, "fp2"),
        ];
        let got = resolve_offer_target(&rows, "10.0.0.5", 12002, false);
        assert!(matches!(got, OfferTargetResolution::Match(r) if r.pubkey_fp == "fp1"));
    }

    // ── parse_resp ───────────────────────────────────────────────────────────

    fn frame(msg: &Response) -> Vec<u8> {
        serde_json::to_vec(msg).unwrap()
    }

    #[test]
    fn parse_resp_returns_result_value() {
        let resp = Response::ok(serde_json::json!(1), serde_json::json!({"mesh_id": "p1"}));
        let got = parse_resp(&frame(&resp)).unwrap();
        assert_eq!(got["mesh_id"], serde_json::json!("p1"));
    }

    #[test]
    fn parse_resp_surfaces_peer_error() {
        let resp = Response::err(
            serde_json::json!(1),
            utils::jsonrpc::ErrorObject::invalid_params("bad code"),
        );
        let err = parse_resp(&frame(&resp)).unwrap_err();
        let msg = format!("{err:#}");
        assert!(msg.contains("peer returned error"), "got: {msg}");
        assert!(msg.contains("bad code"), "got: {msg}");
    }

    #[test]
    fn parse_resp_errors_when_no_result() {
        // Response with neither result nor error → "response had no result".
        let raw = br#"{"jsonrpc":"2.0","id":1}"#;
        let err = parse_resp(raw).unwrap_err();
        assert!(
            format!("{err:#}").contains("response had no result"),
            "got: {err:#}"
        );
    }

    #[test]
    fn parse_resp_rejects_non_response_message() {
        // A request-shaped frame parses as Message::Request → unexpected type.
        let raw = br#"{"jsonrpc":"2.0","id":1,"method":"mesh/ping"}"#;
        let err = parse_resp(raw).unwrap_err();
        assert!(
            format!("{err:#}").contains("unexpected message type"),
            "got: {err:#}"
        );
    }

    #[test]
    fn parse_resp_errors_on_invalid_json() {
        let err = parse_resp(b"not json at all").unwrap_err();
        // Any deserialize failure is fine; just confirm it is an error path.
        assert!(!format!("{err:#}").is_empty());
    }

    #[test]
    fn parse_resp_treats_null_result_as_absent() {
        // A null `result` round-trips to an absent field on the wire, so
        // parse_resp's `.context("response had no result")` fires — a null
        // payload is indistinguishable from "no result" here.
        let resp = Response::ok(serde_json::json!(1), serde_json::Value::Null);
        let err = parse_resp(&frame(&resp)).unwrap_err();
        assert!(
            format!("{err:#}").contains("response had no result"),
            "got: {err:#}"
        );
    }

    #[test]
    fn parse_resp_returns_array_and_nested_object() {
        let payload = serde_json::json!({"peers": [{"id": "p1"}, {"id": "p2"}]});
        let resp = Response::ok(serde_json::json!(7), payload);
        let got = parse_resp(&frame(&resp)).unwrap();
        assert_eq!(got["peers"][1]["id"], serde_json::json!("p2"));
    }

    #[test]
    fn parse_resp_error_takes_precedence_over_result_field() {
        // When both an error and (conceptually) a result could be present, the
        // error branch wins — parse_resp checks `resp.error` first.
        let resp = Response::err(
            serde_json::json!(9),
            utils::jsonrpc::ErrorObject::internal("boom"),
        );
        let err = parse_resp(&frame(&resp)).unwrap_err();
        let msg = format!("{err:#}");
        assert!(msg.contains("peer returned error"), "got: {msg}");
        assert!(msg.contains("boom"), "got: {msg}");
    }

    // ── cmd_mesh_ca_rotate argument validation (pre-I/O guard) ─────────────────
    //
    // The `overlap_days` bound is checked before any filesystem/DB access, so
    // out-of-range values are fully deterministic without a daemon or PKI dir.

    #[tokio::test]
    async fn ca_rotate_rejects_zero_overlap() {
        let err = cmd_mesh_ca_rotate(0).await.unwrap_err();
        assert!(
            format!("{err:#}").contains("overlap-days must be between 1 and 90"),
            "got: {err:#}"
        );
    }

    #[tokio::test]
    async fn ca_rotate_rejects_negative_overlap() {
        let err = cmd_mesh_ca_rotate(-5).await.unwrap_err();
        assert!(
            format!("{err:#}").contains("between 1 and 90"),
            "got: {err:#}"
        );
    }

    #[tokio::test]
    async fn ca_rotate_rejects_overlap_above_ceiling() {
        // 91 is one past the inclusive upper bound.
        let err = cmd_mesh_ca_rotate(91).await.unwrap_err();
        assert!(
            format!("{err:#}").contains("between 1 and 90"),
            "got: {err:#}"
        );
    }

    #[tokio::test]
    async fn ca_rotate_rejects_far_above_ceiling() {
        let err = cmd_mesh_ca_rotate(100_000).await.unwrap_err();
        assert!(
            format!("{err:#}").contains("between 1 and 90"),
            "got: {err:#}"
        );
    }

    // ── resolve_offer_target — additional distinct branches ───────────────────

    #[test]
    fn resolve_match_by_hostname_with_explicit_matching_port() {
        // Explicit port that DOES match, selection by hostname (not addr).
        let rows = vec![mk_disc("10.0.0.5", "host-g", 12002, "fp1")];
        let got = resolve_offer_target(&rows, "host-g", 12002, false);
        assert!(matches!(got, OfferTargetResolution::Match(r) if r.pubkey_fp == "fp1"));
    }

    #[test]
    fn resolve_no_match_when_only_port_matches_but_host_differs() {
        // Port matches but neither addr nor hostname does → NoMatch.
        let rows = vec![mk_disc("10.0.0.5", "host-g", 12002, "fp1")];
        let got = resolve_offer_target(&rows, "host-zzz", 12002, false);
        assert!(matches!(got, OfferTargetResolution::NoMatch));
    }

    #[test]
    fn resolve_ambiguous_across_three_rows_default_port() {
        let rows = vec![
            mk_disc("10.0.0.5", "host-g", 12002, "fp1"),
            mk_disc("10.0.0.5", "host-g", 12003, "fp2"),
            mk_disc("10.0.0.5", "host-g", 12004, "fp3"),
        ];
        match resolve_offer_target(&rows, "host-g", 0, true) {
            OfferTargetResolution::Ambiguous(hits) => assert_eq!(hits.len(), 3),
            other => panic!("expected Ambiguous, got {other:?}"),
        }
    }

    #[test]
    fn resolve_selects_correct_row_among_distinct_hosts() {
        // Query addr matches exactly one of several distinct hosts.
        let rows = vec![
            mk_disc("10.0.0.5", "host-g", 12002, "fp1"),
            mk_disc("192.0.2.6", "host-h", 12002, "fp2"),
            mk_disc("10.0.0.7", "host-i", 12002, "fp3"),
        ];
        let got = resolve_offer_target(&rows, "192.0.2.6", 12002, true);
        assert!(matches!(got, OfferTargetResolution::Match(r) if r.pubkey_fp == "fp2"));
    }

    #[test]
    fn resolve_ambiguous_when_query_is_addr_of_one_and_hostname_of_another() {
        // `host_matches` fires on either addr OR hostname, so a value that is
        // one row's addr and another row's hostname hits both → Ambiguous.
        let rows = vec![
            mk_disc("shared", "host-g", 12002, "fp1"),
            mk_disc("10.0.0.9", "shared", 12002, "fp2"),
        ];
        match resolve_offer_target(&rows, "shared", 0, true) {
            OfferTargetResolution::Ambiguous(hits) => assert_eq!(hits.len(), 2),
            other => panic!("expected Ambiguous, got {other:?}"),
        }
    }

    #[test]
    fn resolve_explicit_port_narrows_ambiguous_hostname_to_one() {
        let rows = vec![
            mk_disc("10.0.0.5", "host-g", 12002, "fp1"),
            mk_disc("10.0.0.5", "host-g", 12003, "fp2"),
        ];
        let got = resolve_offer_target(&rows, "host-g", 12003, false);
        assert!(matches!(got, OfferTargetResolution::Match(r) if r.pubkey_fp == "fp2"));
    }

    // ── classify_accept_lookup — additional distinct values ───────────────────

    #[test]
    fn classify_expired_large_gap() {
        let o = mk_offer(0);
        let got = classify_accept_lookup(Some(o), 1_000_000);
        assert!(matches!(
            got,
            AcceptLookup::Expired {
                expired_secs_ago: 1_000_000
            }
        ));
    }

    #[test]
    fn classify_active_far_in_future_preserves_ttl_fields() {
        let o = mk_offer(i64::MAX);
        match classify_accept_lookup(Some(o), 1_000) {
            AcceptLookup::Active(p) => assert_eq!(p.expires_at, i64::MAX),
            other => panic!("expected Active, got {other:?}"),
        }
    }

    #[test]
    fn classify_not_found_independent_of_now() {
        // No offer → NotFound regardless of the clock value.
        assert!(matches!(
            classify_accept_lookup(None, i64::MIN),
            AcceptLookup::NotFound
        ));
        assert!(matches!(
            classify_accept_lookup(None, i64::MAX),
            AcceptLookup::NotFound
        ));
    }

    // ── print_cert_row — parse-error branch (does not panic on junk PEM) ──────

    #[test]
    fn print_cert_row_handles_unparseable_pem_without_panicking() {
        // The `Err` arm of `cert_days_remaining` must be handled gracefully:
        // the row is printed as a parse-error rather than propagating/panicking.
        print_cert_row(
            "junk",
            "-----BEGIN CERTIFICATE-----\nnotbase64\n-----END CERTIFICATE-----",
            7,
        );
        print_cert_row("empty", "", utils::pki::PEER_REFRESH_THRESHOLD_DAYS);
    }

    // ── DB-backed CLI command handlers ────────────────────────────────────────
    //
    // These exercise the read/print command bodies against an ephemeral,
    // migrated SQLite scoped via `with_db_path`. They deliberately avoid any
    // command that touches `pki_dir()` (real `$HOME`) so the suite never reads
    // or mutates the developer's actual mesh PKI material.

    fn tmp_db() -> tempfile::NamedTempFile {
        tempfile::NamedTempFile::new().unwrap()
    }

    #[tokio::test]
    async fn cmd_mesh_discover_empty_then_populated() {
        let tmp = tmp_db();
        db::with_db_path(tmp.path().to_path_buf(), async move {
            // Empty branch (the "no peers discovered yet" message path).
            cmd_mesh_discover().unwrap();
            let conn = db::open_default().unwrap();
            pdb::upsert_discovery(
                &conn,
                pdb::DiscoveredPeer {
                    pubkey_fp: "fp-1",
                    peer_id: None,
                    hostname: "host-x",
                    addr: "10.0.0.7",
                    port: 12002,
                    state: "unclaimed",
                    can_invite: true,
                },
            )
            .unwrap();
            drop(conn);
            // Populated branch (the table-printing loop).
            cmd_mesh_discover().unwrap();
            // Confirm the row the loop iterates actually landed.
            let conn = db::open_default().unwrap();
            assert_eq!(pdb::list_discovery(&conn).unwrap().len(), 1);
        })
        .await;
    }

    #[tokio::test]
    async fn cmd_mesh_pending_empty_then_populated() {
        let tmp = tmp_db();
        db::with_db_path(tmp.path().to_path_buf(), async move {
            // Empty branch.
            cmd_mesh_pending().unwrap();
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
            drop(conn);
            // Populated branch (expires-in / from-... print loop).
            cmd_mesh_pending().unwrap();
            let conn = db::open_default().unwrap();
            assert_eq!(pdb::list_pending_offers(&conn, "in").unwrap().len(), 1);
        })
        .await;
    }

    #[tokio::test]
    async fn cmd_mesh_list_empty_then_active_and_departed() {
        let tmp = tmp_db();
        db::with_db_path(tmp.path().to_path_buf(), async move {
            // Empty branch (the "no mesh peers" message).
            cmd_mesh_list().unwrap();
            let active = utils::id::new();
            let gone = utils::id::new();
            let conn = db::open_default().unwrap();
            pdb::upsert_peer(
                &conn,
                pdb::PeerEndpoint {
                    peer_id: &active,
                    hostname: "host-a",
                    addr: "10.0.0.1",
                    port: 12002,
                },
                Some("fp"),
                "ca",
            )
            .unwrap();
            pdb::upsert_peer(
                &conn,
                pdb::PeerEndpoint {
                    peer_id: &gone,
                    hostname: "host-b",
                    addr: "10.0.0.2",
                    port: 12002,
                },
                Some("fp2"),
                "ca",
            )
            .unwrap();
            pdb::mark_peer_departed(&conn, &gone).unwrap();
            drop(conn);
            // Populated branch, exercising both the "active" and "DEPARTED"
            // status arms of the print loop.
            cmd_mesh_list().unwrap();
            let conn = db::open_default().unwrap();
            assert_eq!(pdb::list_peers(&conn).unwrap().len(), 2);
        })
        .await;
    }

    #[tokio::test]
    async fn cmd_mesh_accept_unknown_code_reports_not_recognized() {
        // Empty DB → no offer matches the typed code → the NotFound arm bails
        // with the "not recognized" guidance, before any PKI/network access.
        let tmp = tmp_db();
        db::with_db_path(tmp.path().to_path_buf(), async move {
            let err = cmd_mesh_accept("zzzzzz").await.unwrap_err();
            assert!(
                format!("{err:#}").contains("pairing code not recognized"),
                "got: {err:#}"
            );
        })
        .await;
    }

    #[tokio::test]
    #[serial_test::serial(env)]
    async fn cmd_mesh_accept_expired_offer_reports_expiry() {
        // An inbound offer whose TTL already elapsed classifies as Expired, so
        // accept bails with the "expired … ago" message (and the 600s TTL hint)
        // rather than dialing. Insert with a negative ttl so expires_at < now.
        let tmp = tmp_db();
        db::with_db_path(tmp.path().to_path_buf(), async move {
            let code = "abc123";
            let conn = db::open_default().unwrap();
            pdb::insert_pending_offer(
                &conn,
                pdb::NewPendingOffer {
                    offer_id: "offer-expired",
                    direction: "in",
                    peer_pubkey_fp: "fp-in",
                    peer_hostname: "host-in",
                    peer_addr: "10.0.0.8",
                    peer_port: 12002,
                    code_hash: &pdb::hash_code(code),
                    mesh_ca_cert_pem: None,
                    inviter_peer_id: Some("inviter-1"),
                    mesh_id: Some("mesh-1"),
                    ttl_secs: -100,
                    code_plain: None,
                    candidate_addrs: &[],
                },
            )
            .unwrap();
            drop(conn);
            let err = cmd_mesh_accept(code).await.unwrap_err();
            let msg = format!("{err:#}");
            assert!(msg.contains("expired"), "got: {msg}");
            assert!(msg.contains("600s"), "got: {msg}");
        })
        .await;
    }

    // ── cmd_mesh_leave ─────────────────────────────────────────────────────────
    //
    // Point `HOME` at a throwaway dir so `pki_dir()` resolves inside the tempdir
    // (no mesh material exists there, so the mesh-PKI removal is a safe no-op and
    // the developer's real `~/.orca` is never touched).
    //
    // Returns a guard that restores the prior HOME on drop. Bind it for the whole
    // test body: `let _home = set_home(dir);`.
    #[must_use]
    fn set_home(dir: &std::path::Path) -> system::test_env::EnvSnapshot {
        system::test_env::pin_home(dir)
    }

    #[serial_test::serial(env)]
    #[tokio::test]
    async fn cmd_mesh_leave_no_flags_wipes_membership_only() {
        let _env = system::test_env::snapshot();
        let home = tempfile::tempdir().unwrap();
        let _home = set_home(home.path());
        let tmp = tmp_db();
        db::with_db_path(tmp.path().to_path_buf(), async move {
            let conn = db::open_default().unwrap();
            let pid = utils::id::new();
            pdb::upsert_peer(
                &conn,
                pdb::PeerEndpoint {
                    peer_id: &pid,
                    hostname: "host-a",
                    addr: "10.0.0.1",
                    port: 12002,
                },
                Some("fp"),
                "ca",
            )
            .unwrap();
            pdb::mark_peer_departed(&conn, &pid).unwrap();
            pdb::set_mesh_id(&conn, "mesh-xyz").unwrap();
            // Insert a secret that must survive when no wipe flag is passed.
            conn.execute(
                "INSERT INTO secrets (name, backend) VALUES ('keep', 'env')",
                [],
            )
            .unwrap();
            drop(conn);

            cmd_mesh_leave(false, false).await.unwrap();

            let conn = db::open_default().unwrap();
            // Membership state is gone…
            assert!(pdb::list_peers(&conn).unwrap().is_empty());
            assert!(pdb::get_mesh_id(&conn).unwrap().is_none());
            // …but secrets are untouched without a wipe flag.
            let n: i64 = conn
                .query_row("SELECT COUNT(*) FROM secrets", [], |r| r.get(0))
                .unwrap();
            assert_eq!(n, 1, "secrets must be preserved when no wipe requested");
        })
        .await;
    }

    #[serial_test::serial(env)]
    #[tokio::test]
    async fn cmd_mesh_leave_wipe_all_clears_secrets_and_plugin_tables() {
        let _env = system::test_env::snapshot();
        let home = tempfile::tempdir().unwrap();
        let _home = set_home(home.path());
        let tmp = tmp_db();
        db::with_db_path(tmp.path().to_path_buf(), async move {
            let conn = db::open_default().unwrap();
            conn.execute(
                "INSERT INTO secrets (name, backend) VALUES ('s1', 'env')",
                [],
            )
            .unwrap();
            drop(conn);

            // No peers → the best-effort notify loop is skipped entirely.
            cmd_mesh_leave(false, true).await.unwrap();

            let conn = db::open_default().unwrap();
            let n: i64 = conn
                .query_row("SELECT COUNT(*) FROM secrets", [], |r| r.get(0))
                .unwrap();
            assert_eq!(n, 0, "wipe_all must clear the secrets table");
        })
        .await;
    }

    // ── cmd_mesh_cert_status ───────────────────────────────────────────────────

    #[serial_test::serial(env)]
    #[test]
    fn cmd_mesh_cert_status_not_a_member_returns_ok() {
        let _env = system::test_env::snapshot();
        // HOME points at an empty tempdir → no mesh CA cert on disk → the
        // "(not a mesh member …)" early-return branch, without touching PKI.
        let home = tempfile::tempdir().unwrap();
        let _home = set_home(home.path());
        cmd_mesh_cert_status().unwrap();
        assert!(!utils::pki::mesh_ca_cert_path(&pki_dir()).exists());
    }

    // ── cmd_mesh_ca_rotate — missing-CA-key guard (post-range, pre-rotate) ──────

    #[serial_test::serial(env)]
    #[tokio::test]
    async fn ca_rotate_bails_without_mesh_ca_key() {
        let _env = system::test_env::snapshot();
        // Valid overlap passes the range check, then the `has_mesh_ca_key` guard
        // fires because the tempdir HOME holds no mesh key.
        let home = tempfile::tempdir().unwrap();
        let _home = set_home(home.path());
        let err = cmd_mesh_ca_rotate(7).await.unwrap_err();
        assert!(
            format!("{err:#}").contains("does not have the mesh CA key"),
            "got: {err:#}"
        );
    }

    // ── cmd_mesh_accept — active offer with no CA cert ─────────────────────────
    //
    // An offer that classifies Active but carries no `mesh_ca_cert_pem` makes
    // accept fail with a specific message *after* the mesh dir is created but
    // *before* any network dial. HOME points at a tempdir so the mesh dir is
    // created there, never in the developer's real `~/.orca`.
    #[serial_test::serial(env)]
    #[tokio::test]
    async fn cmd_mesh_accept_active_offer_without_ca_cert_errors() {
        let _env = system::test_env::snapshot();
        let home = tempfile::tempdir().unwrap();
        let _home = set_home(home.path());
        let tmp = tmp_db();
        db::with_db_path(tmp.path().to_path_buf(), async move {
            let code = "livecode";
            let conn = db::open_default().unwrap();
            pdb::insert_pending_offer(
                &conn,
                pdb::NewPendingOffer {
                    offer_id: "offer-live",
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
            let err = cmd_mesh_accept(code).await.unwrap_err();
            assert!(
                format!("{err:#}").contains("offer has no mesh CA cert"),
                "got: {err:#}"
            );
        })
        .await;
    }

    // ── push_pairing_offer / cmd_mesh_offer — not-a-member guard ───────────────
    //
    // With HOME at an empty tempdir there is no mesh client bundle, so the
    // inviter-side flows bail with the "not a mesh member yet" guidance before
    // touching discovery or the network.
    #[serial_test::serial(env)]
    #[tokio::test]
    async fn push_pairing_offer_bails_when_not_a_member() {
        let _env = system::test_env::snapshot();
        let home = tempfile::tempdir().unwrap();
        let _home = set_home(home.path());
        let tmp = tmp_db();
        db::with_db_path(tmp.path().to_path_buf(), async move {
            let err = push_pairing_offer("10.0.0.9:12002").await.unwrap_err();
            assert!(
                format!("{err:#}").contains("not a mesh member yet"),
                "got: {err:#}"
            );
        })
        .await;
    }

    #[serial_test::serial(env)]
    #[tokio::test]
    async fn cmd_mesh_offer_bails_when_not_a_member() {
        let _env = system::test_env::snapshot();
        let home = tempfile::tempdir().unwrap();
        let _home = set_home(home.path());
        let tmp = tmp_db();
        db::with_db_path(tmp.path().to_path_buf(), async move {
            let err = cmd_mesh_offer("host-z:12002").await.unwrap_err();
            assert!(
                format!("{err:#}").contains("not a mesh member yet"),
                "got: {err:#}"
            );
        })
        .await;
    }

    // ── cmd_mesh_leave — wipe_secrets only (plugin tables preserved) ───────────
    #[serial_test::serial(env)]
    #[tokio::test]
    async fn cmd_mesh_leave_wipe_secrets_only_clears_secrets_keeps_plugin_data() {
        let _env = system::test_env::snapshot();
        let home = tempfile::tempdir().unwrap();
        let _home = set_home(home.path());
        let tmp = tmp_db();
        db::with_db_path(tmp.path().to_path_buf(), async move {
            let conn = db::open_default().unwrap();
            conn.execute(
                "INSERT INTO secrets (name, backend) VALUES ('s1', 'env')",
                [],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO plugin_data (plugin_id, key, value) VALUES ('p', 'k', 'v')",
                [],
            )
            .unwrap();
            drop(conn);

            // wipe_secrets=true, wipe_all=false → secrets cleared, plugin_data kept.
            cmd_mesh_leave(true, false).await.unwrap();

            let conn = db::open_default().unwrap();
            let secrets: i64 = conn
                .query_row("SELECT COUNT(*) FROM secrets", [], |r| r.get(0))
                .unwrap();
            assert_eq!(secrets, 0, "wipe_secrets must clear the secrets table");
            let plugin: i64 = conn
                .query_row("SELECT COUNT(*) FROM plugin_data", [], |r| r.get(0))
                .unwrap();
            assert_eq!(plugin, 1, "plugin_data must survive a secrets-only wipe");
        })
        .await;
    }

    // ── mesh_join_core — pre-dial parse guards (no HOME / network needed) ───────
    //
    // `parse_peer_addr` runs before any bootstrap-key load or TCP dial, so these
    // input-shape failures are fully deterministic and touch neither PKI nor the
    // network.

    #[tokio::test]
    async fn mesh_join_core_rejects_empty_addr() {
        let err = mesh_join_core(
            "",
            None,
            None,
            "s.0000000000000000000000000000000000000000000000000000000000000000",
        )
        .await
        .err()
        .unwrap();
        assert!(
            format!("{err:#}").contains("empty peer address"),
            "got: {err:#}"
        );
    }

    #[tokio::test]
    async fn mesh_join_core_refuses_without_token() {
        let err = mesh_join_core("127.0.0.1", Some(1), None, " ")
            .await
            .err()
            .unwrap();
        assert!(
            format!("{err:#}").contains("requires a join token"),
            "got: {err:#}"
        );
    }

    #[test]
    fn join_token_resolves_from_argv_stdin_or_env() {
        let none = std::io::empty();
        assert_eq!(
            resolve_join_token_from(Some("argv"), Some("env".into()), none).unwrap(),
            "argv"
        );
        assert_eq!(
            resolve_join_token_from(Some("-"), Some("env".into()), &b"piped\n"[..]).unwrap(),
            "piped"
        );
        assert_eq!(
            resolve_join_token_from(None, Some(" env \n".into()), std::io::empty()).unwrap(),
            "env"
        );
        for err in [
            resolve_join_token_from(None, None, std::io::empty()),
            resolve_join_token_from(Some("-"), None, &b"\n"[..]),
        ] {
            assert!(format!("{:#}", err.unwrap_err()).contains("ORCA_JOIN_TOKEN"),);
        }
    }

    #[tokio::test]
    async fn mesh_join_core_refuses_a_token_without_a_ca_pin() {
        for token in [
            "secret",
            "secret.abc",
            ".0000000000000000000000000000000000000000000000000000000000000000",
        ] {
            let err = mesh_join_core("127.0.0.1", Some(1), None, token)
                .await
                .err()
                .unwrap();
            assert!(
                format!("{err:#}").contains("malformed join token"),
                "{token}: {err:#}"
            );
        }
    }

    async fn serve_fake_inviter(
        pki: std::path::PathBuf,
    ) -> (u16, Arc<std::sync::Mutex<Vec<(String, serde_json::Value)>>>) {
        let acceptor = crate::mesh_listener::build_acceptor(&pki).unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let frames = Arc::new(std::sync::Mutex::new(Vec::new()));
        let seen = frames.clone();
        tokio::spawn(async move {
            loop {
                let Ok((tcp, _)) = listener.accept().await else {
                    return;
                };
                let Ok(mut tls) = acceptor.accept(tcp).await else {
                    continue;
                };
                let Ok(raw) = read_frame(&mut tls).await else {
                    continue;
                };
                let req: Request = serde_json::from_slice(&raw).unwrap();
                let env: utils::pki::SignedEnvelope =
                    serde_json::from_value(req.params.clone().unwrap()).unwrap();
                let payload: serde_json::Value = serde_json::from_str(&env.payload).unwrap();
                seen.lock().unwrap().push((req.method.clone(), payload));
                let resp = if req.method == crate::bootstrap::MESH_CA_ATTEST_METHOD {
                    let key = utils::pki::load_or_init_bootstrap_key(&pki).unwrap();
                    let fp = utils::pki::bootstrap_pubkey_fingerprint(&key.verifying_key());
                    Response::ok(
                        req.id,
                        serde_json::json!({
                            "mesh_ca_cert_pem": std::fs::read_to_string(utils::pki::mesh_ca_cert_path(&pki)).unwrap(),
                            "attestation_b64": utils::pki::attest_bootstrap_fp(&pki, &fp).unwrap(),
                        }),
                    )
                } else {
                    Response::err(
                        req.id,
                        utils::jsonrpc::ErrorObject::internal("stop after request-offer"),
                    )
                };
                write_frame(&mut tls, &serde_json::to_vec(&resp).unwrap())
                    .await
                    .unwrap();
            }
        });
        (port, frames)
    }

    #[serial_test::serial(env)]
    #[tokio::test]
    async fn mesh_join_core_refuses_a_mismatched_ca_before_any_frame() {
        drop(rustls::crypto::ring::default_provider().install_default());
        let _env = system::test_env::snapshot();
        let home = tempfile::tempdir().unwrap();
        let _home = set_home(home.path());
        drop(system::host_identity::init(home.path()));
        let inviter = tempfile::tempdir().unwrap();
        utils::pki::init_mesh_ca(inviter.path(), "inviter-host").unwrap();
        let (port, frames) = serve_fake_inviter(inviter.path().to_path_buf()).await;
        let token = format!("secret-1.{}", "ab".repeat(32));
        let err = mesh_join_core("127.0.0.1", Some(port), None, &token)
            .await
            .err()
            .unwrap();
        assert!(
            format!("{err:#}").contains("does not match the join token"),
            "got: {err:#}"
        );
        assert!(frames.lock().unwrap().is_empty());
    }

    #[serial_test::serial(env)]
    #[tokio::test]
    async fn mesh_join_core_with_the_pinned_ca_sends_only_the_secret() {
        drop(rustls::crypto::ring::default_provider().install_default());
        let _env = system::test_env::snapshot();
        let home = tempfile::tempdir().unwrap();
        let _home = set_home(home.path());
        drop(system::host_identity::init(home.path()));
        let inviter = tempfile::tempdir().unwrap();
        utils::pki::init_mesh_ca(inviter.path(), "inviter-host").unwrap();
        let ca_pem =
            std::fs::read_to_string(utils::pki::mesh_ca_cert_path(inviter.path())).unwrap();
        let (port, frames) = serve_fake_inviter(inviter.path().to_path_buf()).await;
        let token = format!("secret-2.{}", utils::pki::mesh_ca_pin(&ca_pem).unwrap());
        let err = mesh_join_core("127.0.0.1", Some(port), None, &token)
            .await
            .err()
            .unwrap();
        assert!(
            format!("{err:#}").contains("stop after request-offer"),
            "got: {err:#}"
        );
        let frames = frames.lock().unwrap();
        assert_eq!(frames.len(), 2);
        assert_eq!(frames[0].0, crate::bootstrap::MESH_CA_ATTEST_METHOD);
        assert_eq!(frames[1].0, "mesh/request-offer");
        assert_eq!(frames[1].1["join_token"], "secret-2");
        drop(frames);
    }

    #[tokio::test]
    async fn mesh_join_core_rejects_invalid_port() {
        // `host:99999` overflows u16 → the `invalid port` parse error fires
        // before any key material is generated.
        let err = mesh_join_core(
            "host-x:99999",
            None,
            None,
            "s.0000000000000000000000000000000000000000000000000000000000000000",
        )
        .await
        .err()
        .unwrap();
        assert!(format!("{err:#}").contains("invalid port"), "got: {err:#}");
    }

    // ── mesh_join_core / cmd_mesh_connect / cmd_mesh_join — dead-port dial ────────
    //
    // A well-formed but unreachable target passes parsing and the bootstrap-key
    // init (HOME points at a tempdir so the key lands there, never in the real
    // `~/.orca`), then fails at `TcpStream::connect`. 127.0.0.1:1 is refused
    // instantly, so no real timeout elapses.

    #[serial_test::serial(env)]
    #[tokio::test]
    async fn mesh_join_core_dead_port_fails_at_connect() {
        let _env = system::test_env::snapshot();
        let home = tempfile::tempdir().unwrap();
        let _home = set_home(home.path());
        // machine_id() (called before the dial) requires a one-time global init.
        drop(system::host_identity::init(home.path()));
        let err = mesh_join_core(
            "127.0.0.1",
            Some(1),
            None,
            "s.0000000000000000000000000000000000000000000000000000000000000000",
        )
        .await
        .err()
        .unwrap();
        assert!(
            format!("{err:#}").contains("connect 127.0.0.1:1"),
            "got: {err:#}"
        );
    }

    #[serial_test::serial(env)]
    #[tokio::test]
    async fn cmd_mesh_connect_dead_port_fails_at_connect() {
        let _env = system::test_env::snapshot();
        let home = tempfile::tempdir().unwrap();
        let _home = set_home(home.path());
        drop(system::host_identity::init(home.path()));
        // Delegates through cmd_mesh_join → mesh_join_core; port 1 parsed from addr.
        let err = cmd_mesh_connect(
            "127.0.0.1:1",
            "s.0000000000000000000000000000000000000000000000000000000000000000",
        )
        .await
        .unwrap_err();
        assert!(
            format!("{err:#}").contains("connect 127.0.0.1:1"),
            "got: {err:#}"
        );
    }

    #[serial_test::serial(env)]
    #[tokio::test]
    async fn cmd_mesh_join_dead_port_fails_at_connect() {
        let _env = system::test_env::snapshot();
        let home = tempfile::tempdir().unwrap();
        let _home = set_home(home.path());
        drop(system::host_identity::init(home.path()));
        let err = cmd_mesh_join(
            "127.0.0.1:1",
            "s.0000000000000000000000000000000000000000000000000000000000000000",
        )
        .await
        .unwrap_err();
        assert!(
            format!("{err:#}").contains("connect 127.0.0.1:1"),
            "got: {err:#}"
        );
    }

    // Drives the real dial path end to end, so a spawn anywhere between the
    // tracked dialer and the handshake (which would drop the task-local
    // expected peer id) makes this dial succeed instead of being refused.
    #[serial_test::serial(env)]
    #[tokio::test]
    async fn tracked_dial_refuses_a_peer_answering_with_another_identity() {
        // Fails only when another test already installed one.
        drop(rustls::crypto::ring::default_provider().install_default());
        let _env = system::test_env::snapshot();
        let home = tempfile::tempdir().unwrap();
        let _home = set_home(home.path());
        let tmp = tmp_db();
        db::with_db_path(tmp.path().to_path_buf(), async move {
            let pki = pki_dir();
            utils::pki::init_mesh_ca(&pki, "system-y").unwrap();
            let acceptor = crate::mesh_listener::build_acceptor(&pki).unwrap();
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let port = listener.local_addr().unwrap().port();
            let server = tokio::spawn(async move {
                let (tcp, _) = listener.accept().await.unwrap();
                let _tls = acceptor.accept(tcp).await;
                tokio::time::sleep(Duration::from_secs(5)).await;
            });
            let targets = vec!["127.0.0.1".to_owned()];
            let err =
                crate::dialer::try_targets_tracked(Some("system-x"), &targets, |t| async move {
                    call_mesh_method_pub(&t, port, "mesh/ping", serde_json::json!({})).await
                })
                .await
                .unwrap_err();
            assert!(
                format!("{err:#}").contains("answered as system system-y"),
                "got: {err:#}"
            );
            server.abort();
        })
        .await;
    }

    #[serial_test::serial(env)]
    #[tokio::test]
    async fn mesh_join_core_refuses_an_inviter_with_another_fp_before_sending() {
        drop(rustls::crypto::ring::default_provider().install_default());
        let _env = system::test_env::snapshot();
        let home = tempfile::tempdir().unwrap();
        let _home = set_home(home.path());
        drop(system::host_identity::init(home.path()));
        let inviter = tempfile::tempdir().unwrap();
        utils::pki::init_mesh_ca(inviter.path(), "inviter-host").unwrap();
        let ca_pem =
            std::fs::read_to_string(utils::pki::mesh_ca_cert_path(inviter.path())).unwrap();
        let (port, frames) = serve_fake_inviter(inviter.path().to_path_buf()).await;
        let token = format!("secret-3.{}", utils::pki::mesh_ca_pin(&ca_pem).unwrap());
        let err = mesh_join_core("127.0.0.1", Some(port), Some("fp-other"), &token)
            .await
            .err()
            .unwrap();
        assert!(
            format!("{err:#}").contains("expected fp-other"),
            "got: {err:#}"
        );
        let frames = frames.lock().unwrap();
        assert_eq!(frames.len(), 1);
        assert_eq!(frames[0].0, crate::bootstrap::MESH_CA_ATTEST_METHOD);
        drop(frames);
    }

    #[tokio::test]
    async fn a_demoted_holder_that_kept_its_key_is_excluded_from_rotation() {
        let dir = tempfile::tempdir().unwrap();
        let pki = dir.path().join("pki");
        utils::pki::init_mesh_ca(&pki, "holder").unwrap();
        let conn = db::open_unencrypted(&dir.path().join("orca.db")).unwrap();
        let row = |id: &str| pdb::PeerRow {
            peer_id: id.into(),
            peer_hostname: id.into(),
            peer_addr: "127.0.0.1".into(),
            peer_port: 1,
            pubkey_fp: None,
            first_seen_at: 0,
            last_seen_at: 0,
            departed_at: None,
        };
        let (kept, demoted, never) = (utils::id::new(), utils::id::new(), utils::id::new());
        crate::trust_registry::grant(&conn, &pki, &kept).unwrap();
        crate::trust_registry::grant(&conn, &pki, &demoted).unwrap();
        crate::trust_registry::revoke(&conn, &pki, &demoted).unwrap();
        let mut asked = Vec::new();
        let recipients = ca_state_recipients(
            &conn,
            &pki,
            vec![row(&kept), row(&demoted), row(&never)],
            |p| {
                asked.push(p.peer_id.clone());
                async { true }
            },
        )
        .await;
        let ids: Vec<String> = recipients.into_iter().map(|p| p.peer_id).collect();
        assert_eq!(ids, vec![kept.clone()]);
        assert_eq!(asked, vec![kept]);
    }

    #[serial_test::serial(env)]
    #[tokio::test]
    async fn rejoin_drops_local_membership_then_joins_through_the_holder() {
        drop(rustls::crypto::ring::default_provider().install_default());
        let _env = system::test_env::snapshot();
        let home = tempfile::tempdir().unwrap();
        let _home = set_home(home.path());
        drop(system::host_identity::init(home.path()));
        let tmp = tmp_db();
        db::with_db_path(tmp.path().to_path_buf(), async move {
            let conn = db::open_default().unwrap();
            pdb::upsert_peer(
                &conn,
                pdb::PeerEndpoint {
                    peer_id: &utils::id::new(),
                    hostname: "old",
                    addr: "10.0.0.9",
                    port: 1,
                },
                Some("fp"),
                "",
            )
            .unwrap();
            let err = rejoin("127.0.0.1", Some(1), "no-pin").await.err().unwrap();
            assert!(!format!("{err:#}").is_empty());
            assert_eq!(
                pdb::list_peers(&conn).unwrap().len(),
                1,
                "a bad token wipes nothing"
            );

            let inviter = tempfile::tempdir().unwrap();
            utils::pki::init_mesh_ca(inviter.path(), "inviter-host").unwrap();
            let ca_pem =
                std::fs::read_to_string(utils::pki::mesh_ca_cert_path(inviter.path())).unwrap();
            let (port, frames) = serve_fake_inviter(inviter.path().to_path_buf()).await;
            let token = format!("secret-3.{}", utils::pki::mesh_ca_pin(&ca_pem).unwrap());
            let err = rejoin("127.0.0.1", Some(port), &token).await.err().unwrap();
            assert!(
                format!("{err:#}").contains("stop after request-offer"),
                "got: {err:#}"
            );
            assert!(pdb::list_peers(&conn).unwrap().is_empty());
            assert_eq!(frames.lock().unwrap().len(), 2);
        })
        .await;
    }

    #[serial_test::serial(env)]
    #[tokio::test]
    async fn mesh_join_core_dials_through_when_the_inviter_fp_matches() {
        drop(rustls::crypto::ring::default_provider().install_default());
        let _env = system::test_env::snapshot();
        let home = tempfile::tempdir().unwrap();
        let _home = set_home(home.path());
        drop(system::host_identity::init(home.path()));
        let inviter = tempfile::tempdir().unwrap();
        utils::pki::init_mesh_ca(inviter.path(), "inviter-host").unwrap();
        let ca_pem =
            std::fs::read_to_string(utils::pki::mesh_ca_cert_path(inviter.path())).unwrap();
        let key = utils::pki::load_or_init_bootstrap_key(inviter.path()).unwrap();
        let fp = utils::pki::bootstrap_pubkey_fingerprint(&key.verifying_key());
        let (port, frames) = serve_fake_inviter(inviter.path().to_path_buf()).await;
        let token = format!("secret-3.{}", utils::pki::mesh_ca_pin(&ca_pem).unwrap());
        let err = mesh_join_core("127.0.0.1", Some(port), Some(&fp), &token)
            .await
            .err()
            .unwrap();
        assert!(
            format!("{err:#}").contains("stop after request-offer"),
            "got: {err:#}"
        );
        assert_eq!(frames.lock().unwrap().len(), 2);
    }

    #[serial_test::serial(env)]
    #[tokio::test]
    async fn replicate_ca_key_refuses_another_identity_before_sending_the_key() {
        drop(rustls::crypto::ring::default_provider().install_default());
        let _env = system::test_env::snapshot();
        let home = tempfile::tempdir().unwrap();
        let _home = set_home(home.path());
        let tmp = tmp_db();
        db::with_db_path(tmp.path().to_path_buf(), async move {
            let pki = pki_dir();
            utils::pki::init_mesh_ca(&pki, "system-y").unwrap();
            assert!(utils::pki::has_mesh_ca_key(&pki));
            let conn = db::open_default().unwrap();
            pdb::set_secure(&conn, true).unwrap();
            crate::trust_registry::grant(&conn, &pki, "system-x").unwrap();
            let acceptor = crate::mesh_listener::build_acceptor(&pki).unwrap();
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let port = listener.local_addr().unwrap().port();
            let server = tokio::spawn(async move {
                let mut frames = 0;
                while let Ok(Ok((tcp, _))) =
                    tokio::time::timeout(Duration::from_secs(2), listener.accept()).await
                {
                    if let Ok(mut tls) = acceptor.accept(tcp).await {
                        while read_frame(&mut tls).await.is_ok() {
                            frames += 1;
                        }
                    }
                }
                frames
            });
            let peer = pdb::PeerRow {
                peer_id: "system-x".into(),
                peer_hostname: "x".into(),
                peer_addr: "127.0.0.1".into(),
                peer_port: port,
                pubkey_fp: None,
                first_seen_at: 0,
                last_seen_at: 0,
                departed_at: None,
            };
            let err = push_ca_key_to_promoted(&peer, &utils::id::new())
                .await
                .unwrap_err();
            assert!(
                format!("{err:#}").contains("answered as system system-y"),
                "got: {err:#}"
            );
            assert_eq!(
                server.await.unwrap(),
                0,
                "no request may reach the impostor"
            );
        })
        .await;
    }

    // ── call_mesh_method_pub — not-a-member guard (mesh client bundle absent) ───
    //
    // With HOME at an empty tempdir there is no mesh client bundle, so the mTLS
    // dialer bails at bundle load with the "not a mesh member" context before any
    // TCP connect.
    #[serial_test::serial(env)]
    #[tokio::test]
    async fn call_mesh_method_pub_bails_without_mesh_client_bundle() {
        let _env = system::test_env::snapshot();
        let home = tempfile::tempdir().unwrap();
        let _home = set_home(home.path());
        let err = call_mesh_method_pub("127.0.0.1", 1, "mesh/ping", serde_json::json!({}))
            .await
            .unwrap_err();
        assert!(
            format!("{err:#}").contains("not a mesh member"),
            "got: {err:#}"
        );
    }

    #[serial_test::serial(env)]
    #[tokio::test]
    async fn push_ca_key_to_promoted_is_a_no_op_without_a_ca_key() {
        let _env = system::test_env::snapshot();
        let home = tempfile::tempdir().unwrap();
        let _home = set_home(home.path());
        let peer = pdb::PeerRow {
            peer_id: "p1".into(),
            peer_hostname: "host-r".into(),
            peer_addr: "127.0.0.1".into(),
            peer_port: 1,
            pubkey_fp: Some("fp".into()),
            first_seen_at: 0,
            last_seen_at: 0,
            departed_at: None,
        };
        push_ca_key_to_promoted_member(&peer, &utils::id::new())
            .await
            .unwrap();
    }

    // ── dial_bootstrap_pub — dead-port connect failure ────────────────────────
    //
    // The bootstrap dialer uses a pinned pubkey verifier (no client bundle), so
    // it needs no PKI; it fails at `TcpStream::connect` against a refused port.
    #[tokio::test]
    async fn dial_bootstrap_pub_fails_at_connect_on_dead_port() {
        let err = dial_bootstrap_pub(
            "127.0.0.1",
            1,
            "deadbeef",
            "mesh/ping",
            serde_json::json!({}),
        )
        .await
        .unwrap_err();
        assert!(
            format!("{err:#}").contains("connect 127.0.0.1:1"),
            "got: {err:#}"
        );
    }

    // ── cmd_mesh_pair — not-a-member guard ─────────────────────────────────────
    //
    // Mirrors `cmd_mesh_offer` / `push_pairing_offer`: with no mesh client bundle
    // the inviter-side pair flow bails before discovery or network access.
    #[serial_test::serial(env)]
    #[tokio::test]
    async fn cmd_mesh_pair_bails_when_not_a_member() {
        let _env = system::test_env::snapshot();
        let home = tempfile::tempdir().unwrap();
        let _home = set_home(home.path());
        let tmp = tmp_db();
        db::with_db_path(tmp.path().to_path_buf(), async move {
            let err = cmd_mesh_pair("host-z:12002").await.unwrap_err();
            assert!(
                format!("{err:#}").contains("not a mesh member yet"),
                "got: {err:#}"
            );
        })
        .await;
    }
}
