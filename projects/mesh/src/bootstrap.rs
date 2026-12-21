// JSON-RPC envelopes are inherently opaque at the wire boundary; mirroring
// the allow in projects/sdk/rust/src/jsonrpc.rs.
#![allow(clippy::disallowed_types)]

//! Server-side handler for SNI=mesh-bootstrap.orca.local.
//!
//! Two methods live here, both unauthenticated at the TLS layer and gated by
//! signed-envelope verification at the application layer:
//!
//!   mesh/offer        — inviter → joiner. Inviter pushes an offer (mesh CA
//!                      cert, mesh id, hashed pairing code, TTL). Joiner stores
//!                      a pending_offer row and surfaces via `orca mesh pending`.
//!
//!   mesh/join-confirm — joiner → inviter. After the user types `orca mesh accept
//!                      <code>` on the joiner, the joiner dials back here with
//!                      the raw code + CSRs. Inviter looks up the pending
//!                      outbound offer (peer_pubkey_fp from envelope, code_hash
//!                      derived from raw code), verifies, signs CSRs, returns
//!                      the certs.

use super::refusal::{PeerRefusal, peer_facing_error, refuse_unless};
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio_rustls::server::TlsStream;
use tracing::{info, warn};
use utils::framing::{read_frame, write_frame};
use utils::jsonrpc::{ErrorObject, Message, Request, Response};
use utils::pki::PeerRole;
use utils::pki::SignedEnvelope;

use super::pki_dir;
use db::mesh as pdb;

const MESH_OFFER_METHOD: &str = "mesh/offer";
const MESH_JOIN_CONFIRM_METHOD: &str = "mesh/join-confirm";
const MESH_REQUEST_OFFER_METHOD: &str = "mesh/request-offer";
const MESH_REFRESH_CERT_BOOTSTRAP_METHOD: &str = "mesh/refresh-cert-bootstrap";
pub(crate) const MESH_CA_ATTEST_METHOD: &str = "mesh/ca-attest";

/// Joiner → inviter, sent over an unauthenticated bootstrap TLS session (the
/// joiner doesn't know the inviter's fp yet — TOFU). The inviter responds
/// with a `RequestOfferResult` carrying the full signed `mesh/offer` payload
/// the joiner would otherwise receive via an inviter-pushed offer. Refused
/// unless `join_token` is a live, unused, admin-issued join token.
///
/// `joiner_pubkey_fp` lets the inviter pin the joiner's bootstrap pubkey for
/// the matching `mesh/join-confirm` step that follows, without having to
/// receive an mDNS broadcast first.
#[derive(Debug, Serialize, Deserialize)]
struct RequestOfferBody {
    joiner_peer_id: String,
    joiner_hostname: String,
    joiner_pubkey_fp: String,
    /// Optional human-readable hostname for the inviter's discovery row.
    #[serde(default)]
    joiner_display_name: Option<String>,
    /// The joiner's mesh LISTEN port — the port peers must dial to reach it.
    ///
    /// Required because the inviter cannot infer it: the only port it can see is
    /// `peer.port()`, the ephemeral SOURCE port of the joiner's inbound TCP
    /// connection, which nothing is listening on. Recording that produced a
    /// fleet where all 7 hosts advertised a closed ephemeral port while every
    /// one of them had :12002 open — peers dialled the dead port, got
    /// `tls handshake eof`, marked each other unreachable, and flapped.
    ///
    /// `Option` + `serde(default)` so a peer on an older build still pairs; the
    /// inviter then falls back to the canonical mesh port rather than the socket.
    #[serde(default)]
    joiner_mesh_port: Option<u16>,
    #[serde(default)]
    join_token: Option<String>,
}

/// The joiner's dialable mesh port.
///
/// Prefers what the joiner reported; falls back to this host's own mesh port
/// (the fleet-wide default) when an older build sent nothing. Treats 0 and
/// ephemeral-range ports as unreported: a value in the ephemeral range is the
/// signature of the old bug (a TCP source port), and recording it again would
/// re-break reachability. Falling back to the canonical port is self-healing —
/// a homogeneous fleet listens on the same port, and a wrong-but-plausible
/// guess still beats a port that is guaranteed closed.
fn dialable_joiner_port(reported: Option<u16>) -> u16 {
    const EPHEMERAL_FLOOR: u16 = 32768;
    match reported {
        Some(p) if p != 0 && p < EPHEMERAL_FLOOR => p,
        _ => db::ports::mesh_port(),
    }
}

/// Response to `mesh/request-offer`. Returns the same `code_hint` shape as
/// `mesh/offer` plus the raw fields the joiner needs to land an inbound
/// pending-offer row. The pairing code itself is NOT included — it's printed
/// on the inviter's CLI so the user types it
/// into `orca mesh accept`.
#[derive(Debug, Serialize, Deserialize)]
struct RequestOfferResult {
    /// Inviter's bootstrap-key fp the joiner just spoke to (TOFU echo so the
    /// joiner can record it).
    inviter_pubkey_fp: String,
    inviter_peer_id: String,
    inviter_hostname: String,
    inviter_addr: String,
    inviter_port: u16,
    mesh_ca_cert_pem: String,
    mesh_id: String,
    code_hash: String,
    expires_at: i64,
    #[serde(default)]
    inviter_display_name: Option<String>,
    #[serde(default)]
    code_hint: Option<String>,
    /// Plaintext pairing code, returned only after the joiner presented a valid
    /// admin-issued join token.
    #[serde(default)]
    code_plain: Option<String>,
    /// The inviter's own reachable addresses; the joiner tries each (pinned to
    /// `inviter_pubkey_fp`) for join-confirm. Same fix as the invite path —
    /// robust to the TLS source IP being a tunnel address.
    #[serde(default)]
    inviter_addrs: Vec<String>,
}

/// Signed payload pushed by the inviter. The signing key's fp identifies the
/// inviter; the joiner cross-checks it against the mDNS-advertised fp before
/// surfacing the offer.
#[derive(Debug, Serialize, Deserialize)]
struct OfferBody {
    inviter_peer_id: String,
    /// On the wire this is the inviter's stable identity label (today =
    /// `machine_id_short`). Kept named `inviter_hostname` for wire compat
    /// with rc.≤24 daemons; new field `inviter_display_name` carries the
    /// human-readable hostname.
    inviter_hostname: String,
    inviter_addr: String,
    inviter_port: u16,
    mesh_ca_cert_pem: String,
    mesh_id: String,
    code_hash: String,
    expires_at: i64,
    /// Human-readable hostname (slice 7). Optional + serde(default) so an
    /// rc.25 daemon can parse an rc.24 OfferBody that omits the field.
    #[serde(default)]
    inviter_display_name: Option<String>,
    /// Accepted for wire compat and ignored: an inviter push never admits the
    /// joiner; its operator must `orca mesh accept <code>`.
    #[serde(default)]
    code_plain: Option<String>,
    /// The inviter's own reachable addresses. The joiner tries each (pinned to
    /// the bootstrap fp) for join-confirm rather than trusting only the TLS
    /// source IP. `serde(default)` so an offer from a pre-candidate-addr
    /// inviter parses (joiner then falls back to the source IP).
    #[serde(default)]
    inviter_addrs: Vec<String>,
}

#[derive(Debug, Serialize)]
struct OfferAck {
    /// First few chars of the pairing code that the joiner should display so
    /// the user can confirm visually. (Joiner doesn't know the raw code; it
    /// only has the hash.) Sent as null in v1 — the inviter displays the
    /// code in its own CLI/log output and the user reads from there.
    code_hint: Option<String>,
}

#[derive(Debug, Serialize, Deserialize)]
struct JoinConfirmBody {
    code: String,
    /// Cert CN material — stable `machine_id_short` of the joiner. The
    /// name `joiner_hostname` is kept for wire compat with rc.≤24
    /// daemons (which conflated CN with hostname); new field
    /// `joiner_display_name` carries the human label.
    joiner_hostname: String,
    csr_client_pem: String,
    csr_server_pem: String,
    /// Human-readable hostname (slice 7). Optional + serde(default) for
    /// rc.24 wire compat.
    #[serde(default)]
    joiner_display_name: Option<String>,
}

#[derive(Debug, Serialize)]
struct JoinConfirmResult {
    client_cert_pem: String,
    server_cert_pem: String,
    ca_cert_pem: String,
    inviter_peer_id: String,
    mesh_id: String,
}

pub async fn handle_mesh_bootstrap_connection(
    tls: TlsStream<tokio::net::TcpStream>,
    peer: std::net::SocketAddr,
) -> Result<()> {
    handle_mesh_bootstrap_connection_as(tls, peer, system::host_identity::machine_id()).await
}

/// Serve one bootstrap request as the member `own_id`; envelopes bound to any
/// other receiver are refused.
pub(crate) async fn handle_mesh_bootstrap_connection_as(
    mut tls: TlsStream<tokio::net::TcpStream>,
    peer: std::net::SocketAddr,
    own_id: &str,
) -> Result<()> {
    let frame_bytes = read_frame(&mut tls).await.context("read bootstrap frame")?;
    let msg: Message =
        serde_json::from_slice(&frame_bytes).context("parse bootstrap frame as JSON-RPC")?;
    let request = match msg {
        Message::Request(r) => r,
        Message::Response(_) | Message::Notification(_) => {
            warn!("[mesh-bootstrap] non-request frame; closing");
            return Ok(());
        }
    };

    let response = dispatch(request, peer, own_id).await;
    let envelope = serde_json::to_vec(&response).context("serialize bootstrap response")?;
    write_frame(&mut tls, &envelope)
        .await
        .context("write bootstrap response")?;

    Ok(())
}

async fn dispatch(request: Request, peer: std::net::SocketAddr, own_id: &str) -> Response {
    let id = request.id.clone();
    let method = request.method.as_str();

    let env: SignedEnvelope = match request.params {
        Some(v) => match serde_json::from_value(v) {
            Ok(e) => e,
            Err(e) => {
                return Response::err(
                    id,
                    peer_facing_error(
                        method,
                        &anyhow::Error::new(PeerRefusal(format!(
                            "{method} refused: malformed signed envelope: {e}"
                        ))),
                    ),
                );
            }
        },
        None => {
            return Response::err(
                id,
                ErrorObject::internal("bootstrap requires signed params"),
            );
        }
    };

    match method {
        MESH_OFFER_METHOD => match handle_offer(&env, peer) {
            Ok(ack) => value_response(id, &ack),
            Err(e) => Response::err(id, peer_facing_error(method, &e)),
        },
        MESH_JOIN_CONFIRM_METHOD => match handle_join_confirm(&env) {
            Ok(r) => value_response(id, &r),
            Err(e) => Response::err(id, peer_facing_error(method, &e)),
        },
        MESH_REQUEST_OFFER_METHOD => match handle_request_offer(&env, peer) {
            Ok(r) => value_response(id, &r),
            Err(e) => Response::err(id, peer_facing_error(method, &e)),
        },
        MESH_CA_ATTEST_METHOD => match handle_ca_attest() {
            Ok(r) => value_response(id, &r),
            Err(e) => Response::err(id, peer_facing_error(method, &e)),
        },
        MESH_REFRESH_CERT_BOOTSTRAP_METHOD => match handle_refresh_cert_bootstrap(&env, own_id) {
            Ok(r) => value_response(id, &r),
            Err(e) => Response::err(id, peer_facing_error(method, &e)),
        },
        other => Response::err(
            id,
            ErrorObject::method_not_found(&format!("bootstrap method '{other}' not supported")),
        ),
    }
}

fn handle_offer(env: &SignedEnvelope, peer: std::net::SocketAddr) -> Result<OfferAck> {
    let (body, signer_vk) = utils::pki::verify_envelope::<OfferBody>(env)?;
    let signer_fp = utils::pki::bootstrap_pubkey_fingerprint(&signer_vk);

    let conn = db::open_default()?;
    let offer_id = utils::id::new();
    let ttl = body.expires_at - now_secs();
    if ttl <= 0 {
        anyhow::bail!("offer already expired");
    }
    // The inviter intentionally does not embed its own routable address in the
    // signed body (it may not know which of its interfaces is reachable from
    // here). Fall back to the TLS source IP, which is by definition reachable.
    let inviter_addr_owned: String;
    let inviter_addr: &str = if body.inviter_addr.is_empty() {
        inviter_addr_owned = peer.ip().to_string();
        &inviter_addr_owned
    } else {
        &body.inviter_addr
    };
    let inviter_label =
        select_peer_label(&body.inviter_hostname, body.inviter_display_name.as_deref());
    // Candidate dial-back addresses for join-confirm, most-reliable first: the
    // inviter's self-advertised addresses, then the TLS source IP (always
    // reachable but possibly a tunnel address), then any legacy `inviter_addr`.
    // The joiner tries each pinned to `signer_fp`, so a wrong candidate simply
    // fails the pin and we move on. Deduped, order-preserving.
    let mut candidate_addrs: Vec<String> = Vec::new();
    for a in body
        .inviter_addrs
        .iter()
        .map(String::as_str)
        .chain([inviter_addr, body.inviter_addr.as_str()])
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
            peer_pubkey_fp: &signer_fp,
            peer_hostname: inviter_label,
            peer_addr: inviter_addr,
            peer_port: body.inviter_port,
            code_hash: &body.code_hash,
            mesh_ca_cert_pem: Some(&body.mesh_ca_cert_pem),
            inviter_peer_id: Some(&body.inviter_peer_id),
            mesh_id: Some(&body.mesh_id),
            ttl_secs: ttl,
            code_plain: None,
            candidate_addrs: &candidate_addrs,
        },
    )?;
    info!(
        "[mesh-bootstrap] received offer from {} ({}, {}@{}:{}); run `orca mesh pending` to view",
        body.inviter_hostname, body.inviter_peer_id, signer_fp, inviter_addr, body.inviter_port
    );
    Ok(OfferAck { code_hint: None })
}

fn handle_join_confirm(env: &SignedEnvelope) -> Result<JoinConfirmResult> {
    let (body, signer_vk) = utils::pki::verify_envelope::<JoinConfirmBody>(env)?;
    let signer_fp = utils::pki::bootstrap_pubkey_fingerprint(&signer_vk);

    let conn = db::open_default()?;
    let offer = pdb::find_outbound_offer_by_code_and_fp(&conn, &body.code, &signer_fp)?
        .context("no matching pending outbound offer (wrong code, wrong peer, or expired)")?;
    refuse_taken_joiner_id(
        &conn,
        &body.joiner_hostname,
        &signer_fp,
        system::host_identity::machine_id(),
    )?;

    let pki_d = pki_dir();
    let (client_cert_pem, ca_cert_pem) = utils::pki::sign_peer_csr(
        &pki_d,
        &body.csr_client_pem,
        &body.joiner_hostname,
        PeerRole::Client,
    )?;
    let (server_cert_pem, _) = utils::pki::sign_peer_csr(
        &pki_d,
        &body.csr_server_pem,
        &body.joiner_hostname,
        PeerRole::Server,
    )?;

    // `joiner_hostname` IS the joiner's machine_id_short — the field name
    // is misleading wire-compat (see struct docstring + feedback_no_id_prefixes).
    let joiner_peer_id = body.joiner_hostname.clone();
    let peer_label = select_peer_label(&body.joiner_hostname, body.joiner_display_name.as_deref());
    pdb::upsert_peer(
        &conn,
        pdb::PeerEndpoint {
            peer_id: &joiner_peer_id,
            hostname: peer_label,
            addr: &offer.peer_addr,
            port: offer.peer_port,
        },
        Some(&signer_fp),
        &ca_cert_pem,
    )?;
    // Supersede any stale forget-tombstone for this joiner. `orca mesh join` re-admits
    // a host under its *stable* machine_id, but a prior `mesh-forget` wrote a
    // 30-day replicated delete-tombstone on that same id — so without this the
    // resurrection guard reaps the row we just wrote (roster-sync skips it,
    // apply_pending_deletes evicts it) and the re-pair silently evaporates
    // within one replication cycle. An mTLS-authenticated join-confirm (we just
    // signed the CSR) is a strictly stronger signal than the old forget.
    if let Err(e) = pdb::clear_forget_tombstone(&conn, &joiner_peer_id) {
        tracing::warn!(
            "[mesh] join-confirm: clear forget-tombstone for {joiner_peer_id} failed: {e:#}"
        );
    }
    // Drop any legacy `"unknown"` stub that points at the same joiner. These
    // were materialized by `ensure_peer_stub` for pre-rc.25 mTLS clients
    // whose CN was literally the string `"unknown"`; they're dead weight
    // once the real peer_id row exists at the same address.
    pdb::cleanup_unknown_stub_at(&conn, &offer.peer_addr)?;
    pdb::delete_pending_offer(&conn, &offer.offer_id)?;

    // Defensive: any pending offer that survived migration without an
    // inviter_peer_id field should still resolve to *this host's* identity,
    // not the string "unknown". The offer is on OUR side; we know who we are.
    let inviter_peer_id = offer
        .inviter_peer_id
        .clone()
        .unwrap_or_else(|| system::host_identity::machine_id().to_owned());
    let mesh_id = offer.mesh_id.unwrap_or_else(|| "default".to_owned());

    Ok(JoinConfirmResult {
        client_cert_pem,
        server_cert_pem,
        ca_cert_pem,
        inviter_peer_id,
        mesh_id,
    })
}

/// The joiner's id becomes the CN and identity name of the certs we sign, so
/// an id already held by this system or by another member's bootstrap key
/// would let the joiner answer as that system. A row pinned to the joiner's
/// own key is the same host re-joining; a forgotten id with no row left is
/// re-admitted the same way. A row with no pinned key cannot be matched to
/// the joiner, so it is refused too.
fn refuse_taken_joiner_id(
    conn: &rusqlite::Connection,
    joiner_id: &str,
    signer_fp: &str,
    own_id: &str,
) -> Result<()> {
    refuse_unless!(
        joiner_id != own_id,
        "join refused: {joiner_id} is this system's own id"
    );
    if let Some(fp) = pdb::peer_pubkey_fp_raw(conn, joiner_id)? {
        refuse_unless!(
            fp.as_deref() == Some(signer_fp),
            "join refused: {joiner_id} already belongs to another mesh member; if that \
             member is gone, run `orca system mesh delete --action forget --id \
             {joiner_id}` on this system, then re-join"
        );
    }
    Ok(())
}

/// Body of `mesh/refresh-cert-bootstrap`: a peer whose mesh **leaf** cert has
/// expired (so it can no longer authenticate an mTLS refresh) asks a CA-key
/// holder to re-sign its CSRs. Identity is bound to the signed bootstrap key
/// rather than a client cert — the bootstrap key is long-lived and unaffected
/// by leaf expiry, which is what breaks the "expired leaf can't renew itself"
/// deadlock.
#[derive(Debug, Deserialize)]
struct RefreshCertBootstrapBody {
    joiner_hostname: String,
    csr_client_pem: String,
    csr_server_pem: String,
}

#[derive(Debug, Serialize)]
struct RefreshCertBootstrapResult {
    client_cert_pem: String,
    server_cert_pem: String,
    ca_cert_pem: String,
}

/// Sign refreshed CSRs for a peer over the bootstrap channel. Authorization
/// mirrors the mTLS `handle_refresh_cert` CN check, but binds identity to the
/// envelope signer's bootstrap fp: the signer must be a known, non-departed
/// mesh member whose pinned bootstrap fp matches AND whose peer_id equals the
/// claimed `joiner_hostname` (== machine_id). This ensures an unauthenticated
/// bootstrap caller can only mint leaves for the identity it already owns.
fn handle_refresh_cert_bootstrap(
    env: &SignedEnvelope,
    own_id: &str,
) -> Result<RefreshCertBootstrapResult> {
    let pki_d = pki_dir();
    anyhow::ensure!(
        utils::pki::has_mesh_ca_key(&pki_d),
        "this host does not have the mesh CA key — cannot refresh peer certs"
    );
    let (body, signer_vk) = utils::pki::verify_envelope::<RefreshCertBootstrapBody>(env)?;
    let signer_fp = utils::pki::bootstrap_pubkey_fingerprint(&signer_vk);

    let conn = db::open_default()?;
    let peers = pdb::list_peers(&conn)?;
    let peer = peers
        .iter()
        .find(|p| p.departed_at.is_none() && p.pubkey_fp.as_deref() == Some(signer_fp.as_str()))
        .with_context(|| {
            PeerRefusal(format!(
                "refresh refused: signer fp {signer_fp} is not a known active peer"
            ))
        })?;
    refuse_unless!(
        peer.peer_id == body.joiner_hostname,
        "refresh refused: peer_id ({}) does not match joiner_hostname ({})",
        peer.peer_id,
        body.joiner_hostname
    );
    match env.binding.as_ref() {
        Some(binding) => {
            let now = utils::time::now().unix_seconds();
            binding
                .verify(
                    &signer_vk,
                    MESH_REFRESH_CERT_BOOTSTRAP_METHOD,
                    &peer.peer_id,
                    own_id,
                    env.payload.as_bytes(),
                    now,
                )
                .map_err(|e| {
                    PeerRefusal(utils::pki::with_receiver_time(
                        &format!(
                            "refresh refused: {}",
                            utils::refusal::deny("bound envelope", &format!("{e:#}"))
                        ),
                        now,
                    ))
                })?;
            refuse_unless!(
                pdb::record_mesh_nonce(
                    &conn,
                    pdb::MeshNonce {
                        method: MESH_REFRESH_CERT_BOOTSTRAP_METHOD,
                        sender: &peer.peer_id,
                        nonce: &binding.nonce,
                        expires_at: binding.expires_at
                    },
                    now
                )?,
                "refresh refused: envelope was already delivered (replay)"
            );
            pdb::mark_bound_envelopes(&conn, &peer.peer_id)?;
        }
        None => refuse_unless!(
            crate::trust_registry::unbound_allowed(&conn, &pki_d, &peer.peer_id),
            "refresh refused: envelope is not bound to a receiver and nonce"
        ),
    }

    let (client_cert_pem, ca_cert_pem) = utils::pki::sign_peer_csr(
        &pki_d,
        &body.csr_client_pem,
        &body.joiner_hostname,
        PeerRole::Client,
    )?;
    let (server_cert_pem, _) = utils::pki::sign_peer_csr(
        &pki_d,
        &body.csr_server_pem,
        &body.joiner_hostname,
        PeerRole::Server,
    )?;
    Ok(RefreshCertBootstrapResult {
        client_cert_pem,
        server_cert_pem,
        ca_cert_pem,
    })
}

#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct CaAttestResult {
    pub(crate) mesh_ca_cert_pem: String,
    pub(crate) attestation_b64: String,
}

fn handle_ca_attest() -> Result<CaAttestResult> {
    let pki_d = pki_dir();
    refuse_unless!(
        utils::pki::has_mesh_ca_key(&pki_d),
        "mesh/ca-attest refused: this host cannot admit joiners"
    );
    let mesh_ca_cert_pem = std::fs::read_to_string(utils::pki::mesh_ca_cert_path(&pki_d))
        .context("read mesh CA cert")?;
    let signing = utils::pki::load_or_init_bootstrap_key(&pki_d)?;
    let fp = utils::pki::bootstrap_pubkey_fingerprint(&signing.verifying_key());
    Ok(CaAttestResult {
        mesh_ca_cert_pem,
        attestation_b64: utils::pki::attest_bootstrap_fp(&pki_d, &fp)?,
    })
}

/// Joiner-initiated handshake (Slice JU-3). Joiner calls this over TOFU TLS
/// asking "please offer me membership". We treat the request like an mDNS
/// discovery hit: record the joiner in `mesh_discovery`, mint a pairing code,
/// insert an outbound pending offer keyed by `joiner_pubkey_fp`, and return
/// the offer details so the joiner can land an inbound pending row in the
/// same round-trip.
fn handle_request_offer(
    env: &SignedEnvelope,
    peer: std::net::SocketAddr,
) -> Result<RequestOfferResult> {
    let (body, signer_vk) = utils::pki::verify_envelope::<RequestOfferBody>(env)?;
    let signer_fp = utils::pki::bootstrap_pubkey_fingerprint(&signer_vk);
    // Envelope-signer must match the fp the joiner advertises. Otherwise any
    // signer could request offers for an arbitrary fp.
    if signer_fp != body.joiner_pubkey_fp {
        anyhow::bail!(
            "envelope signer fp {} does not match advertised joiner_pubkey_fp {}",
            signer_fp,
            body.joiner_pubkey_fp
        );
    }

    let conn = db::open_default()?;
    // Inviter must already be a mesh member (have a mesh CA) to invite peers.
    let pki_d = pki_dir();
    let mesh_ca_cert_pem = std::fs::read_to_string(utils::pki::mesh_ca_cert_path(&pki_d))
        .context("this host has no mesh CA; run `orca mesh init` first")?;
    let joiner_label =
        select_peer_label(&body.joiner_hostname, body.joiner_display_name.as_deref());
    let token = body.join_token.as_deref().unwrap_or_default();
    refuse_unless!(
        !token.is_empty() && pdb::consume_join_token(&conn, token)?,
        "mesh/request-offer refused: a valid admin-issued join token is required"
    );
    if pdb::has_open_outbound_offer(&conn, &body.joiner_pubkey_fp)? {
        anyhow::bail!(
            "an outbound offer to {joiner_label} is already pending — try `orca mesh accept` with the existing code"
        );
    }
    let mesh_id = pdb::get_mesh_id(&conn)?.unwrap_or_else(|| "default".to_owned());

    // Record the joiner in discovery (idempotent — same fp = same row).
    // The port peers will DIAL. Never `peer.port()` — see `joiner_mesh_port`.
    let joiner_mesh_port = dialable_joiner_port(body.joiner_mesh_port);
    pdb::upsert_discovery(
        &conn,
        pdb::DiscoveredPeer {
            pubkey_fp: &body.joiner_pubkey_fp,
            peer_id: Some(&body.joiner_peer_id),
            hostname: joiner_label,
            addr: &peer.ip().to_string(),
            port: joiner_mesh_port,
            state: "unclaimed",
            can_invite: true,
        },
    )?;

    let code = crate::scheduler::mint_pairing_code();
    let code_hash = pdb::hash_code(&code);
    let offer_id = utils::id::new();
    let expires_at = now_secs() + crate::scheduler::OFFER_TTL_SECS;
    // Persist the inviter's own peer_id on the pending offer so the matching
    // `mesh/join-confirm` step can echo it back to the joiner. Without this
    // the joiner records the inviter as `"unknown"` and roster-sync skips
    // every row that references it.
    let inviter_peer_id = system::host_identity::machine_id().to_owned();
    pdb::insert_pending_offer(
        &conn,
        pdb::NewPendingOffer {
            offer_id: &offer_id,
            direction: "out",
            peer_pubkey_fp: &body.joiner_pubkey_fp,
            peer_hostname: joiner_label,
            peer_addr: &peer.ip().to_string(),
            peer_port: joiner_mesh_port,
            code_hash: &code_hash,
            mesh_ca_cert_pem: None,
            inviter_peer_id: Some(&inviter_peer_id),
            mesh_id: None,
            ttl_secs: crate::scheduler::OFFER_TTL_SECS,
            code_plain: None,
            candidate_addrs: &[],
        },
    )?;

    info!(
        "[mesh-bootstrap] joiner-initiated request from {} ({}, fp {}) — offer issued",
        joiner_label, body.joiner_peer_id, body.joiner_pubkey_fp
    );

    let signing = utils::pki::load_or_init_bootstrap_key(&pki_d)?;
    let inviter_fp = utils::pki::bootstrap_pubkey_fingerprint(&signing.verifying_key());
    let inviter_hostname = system::host_identity::hostname().to_owned();
    let inviter_display_name = system::host_identity::display_hostname().to_owned();

    Ok(RequestOfferResult {
        inviter_pubkey_fp: inviter_fp,
        inviter_peer_id,
        inviter_hostname,
        inviter_addr: String::new(),
        inviter_port: db::ports::mesh_port(),
        mesh_ca_cert_pem,
        mesh_id,
        code_hash,
        expires_at,
        inviter_display_name: Some(inviter_display_name),
        code_hint: Some(code.chars().take(2).collect()),
        // S1: ship the plaintext code alongside the offer so `orca mesh join`
        // can finish in one command. Authenticity is already covered by
        // the TOFU pubkey pin + signed-envelope echo the joiner verifies;
        // the code's prior role was only operator transcription. Keeping
        // `code_hint` populated so manual `orca mesh accept` still works for
        // out-of-band flows.
        code_plain: Some(code.clone()),
        inviter_addrs: crate::scheduler::self_advertised_addrs(),
    })
}

fn value_response<T: Serialize>(id: Value, v: &T) -> Response {
    match serde_json::to_value(v) {
        Ok(val) => Response::ok(id, val),
        Err(e) => Response::err(id, peer_facing_error("response", &e.into())),
    }
}

use utils::time::now_secs_since_epoch as now_secs;

/// Pick the human-readable label to store in `mesh_peers.peer_hostname` (or
/// `pending_offers.peer_hostname`) for a peer that's announcing itself.
///
/// rc.25+ peers send both an identity CN (`*_hostname` = `machine_id_short`)
/// and an optional `*_display_name`. We prefer the display name when present
/// and non-blank; otherwise fall back to the CN so rc.≤24 peers don't go
/// nameless mid-rollout.
fn select_peer_label<'a>(cn_hostname: &'a str, display_name: Option<&'a str>) -> &'a str {
    match display_name {
        Some(s) if !s.trim().is_empty() => s,
        _ => cn_hostname,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn select_peer_label_prefers_display_name() {
        assert_eq!(select_peer_label("abc123", Some("host-g")), "host-g");
    }

    #[test]
    fn select_peer_label_falls_back_when_none() {
        assert_eq!(select_peer_label("abc123", None), "abc123");
    }

    #[test]
    fn select_peer_label_falls_back_when_blank() {
        assert_eq!(select_peer_label("abc123", Some("")), "abc123");
        assert_eq!(select_peer_label("abc123", Some("   ")), "abc123");
    }

    #[test]
    fn offer_body_deserializes_rc24_without_display_name() {
        let json = serde_json::json!({
            "inviter_peer_id": "abc",
            "inviter_hostname": "abc123",
            "inviter_addr": "10.0.0.1",
            "inviter_port": 12002,
            "mesh_ca_cert_pem": "",
            "mesh_id": "p1",
            "code_hash": "h",
            "expires_at": 0,
        });
        let body: OfferBody = serde_json::from_value(json).unwrap();
        assert_eq!(body.inviter_hostname, "abc123");
        assert!(body.inviter_display_name.is_none());
    }

    #[test]
    fn offer_body_roundtrip_rc25_with_display_name() {
        let json = serde_json::json!({
            "inviter_peer_id": "abc",
            "inviter_hostname": "abc123",
            "inviter_addr": "10.0.0.1",
            "inviter_port": 12002,
            "mesh_ca_cert_pem": "",
            "mesh_id": "p1",
            "code_hash": "h",
            "expires_at": 0,
            "inviter_display_name": "host-g",
        });
        let body: OfferBody = serde_json::from_value(json).unwrap();
        assert_eq!(body.inviter_display_name.as_deref(), Some("host-g"));
    }

    #[test]
    fn join_confirm_body_deserializes_rc24_without_display_name() {
        let json = serde_json::json!({
            "code": "ABC123",
            "joiner_hostname": "xyz789",
            "csr_client_pem": "",
            "csr_server_pem": "",
        });
        let body: JoinConfirmBody = serde_json::from_value(json).unwrap();
        assert_eq!(body.joiner_hostname, "xyz789");
        assert!(body.joiner_display_name.is_none());
    }

    #[test]
    fn request_offer_body_roundtrip() {
        let json = serde_json::json!({
            "joiner_peer_id": "abc",
            "joiner_hostname": "abc123",
            "joiner_pubkey_fp": "fp-deadbeef",
            "joiner_display_name": "host-h",
        });
        let body: RequestOfferBody = serde_json::from_value(json).unwrap();
        assert_eq!(body.joiner_pubkey_fp, "fp-deadbeef");
        assert_eq!(body.joiner_display_name.as_deref(), Some("host-h"));
    }

    #[test]
    fn request_offer_body_optional_display_name() {
        let json = serde_json::json!({
            "joiner_peer_id": "abc",
            "joiner_hostname": "abc123",
            "joiner_pubkey_fp": "fp-deadbeef",
        });
        let body: RequestOfferBody = serde_json::from_value(json).unwrap();
        assert!(body.joiner_display_name.is_none());
    }

    #[test]
    fn request_offer_result_roundtrip() {
        let r = RequestOfferResult {
            inviter_pubkey_fp: "fp-inviter".into(),
            inviter_peer_id: "host-g".into(),
            inviter_hostname: "host-g".into(),
            inviter_addr: String::new(),
            inviter_port: 12002,
            mesh_ca_cert_pem: "ca".into(),
            mesh_id: "p1".into(),
            code_hash: "h".into(),
            expires_at: 1234,
            inviter_display_name: Some("host-g.local".into()),
            code_hint: Some("AB".into()),
            code_plain: None,
            inviter_addrs: vec!["10.0.0.1".into()],
        };
        let v = serde_json::to_value(&r).unwrap();
        let back: RequestOfferResult = serde_json::from_value(v).unwrap();
        assert_eq!(back.inviter_pubkey_fp, "fp-inviter");
        assert_eq!(back.code_hint.as_deref(), Some("AB"));
        assert_eq!(back.expires_at, 1234);
        assert!(back.code_plain.is_none());
    }

    #[test]
    fn join_confirm_body_roundtrip_rc25_with_display_name() {
        let json = serde_json::json!({
            "code": "ABC123",
            "joiner_hostname": "xyz789",
            "csr_client_pem": "",
            "csr_server_pem": "",
            "joiner_display_name": "host-h",
        });
        let body: JoinConfirmBody = serde_json::from_value(json).unwrap();
        assert_eq!(body.joiner_display_name.as_deref(), Some("host-h"));
    }

    #[test]
    fn offer_body_deserializes_rc11_without_code_plain() {
        // rc.≤11 inviters don't send code_plain; must default to None.
        let json = serde_json::json!({
            "inviter_peer_id": "abc",
            "inviter_hostname": "abc123",
            "inviter_addr": "10.0.0.1",
            "inviter_port": 12002,
            "mesh_ca_cert_pem": "",
            "mesh_id": "p1",
            "code_hash": "h",
            "expires_at": 0,
        });
        let body: OfferBody = serde_json::from_value(json).unwrap();
        assert!(body.code_plain.is_none());
    }

    #[test]
    fn offer_body_deserializes_rc12_with_code_plain() {
        let json = serde_json::json!({
            "inviter_peer_id": "abc",
            "inviter_hostname": "abc123",
            "inviter_addr": "10.0.0.1",
            "inviter_port": 12002,
            "mesh_ca_cert_pem": "",
            "mesh_id": "p1",
            "code_hash": "h",
            "expires_at": 0,
            "code_plain": "ABCDEF",
        });
        let body: OfferBody = serde_json::from_value(json).unwrap();
        assert_eq!(body.code_plain.as_deref(), Some("ABCDEF"));
    }

    #[test]
    fn request_offer_result_code_plain_defaults_none() {
        // Older inviters omit code_plain; must not break deserialization.
        let json = serde_json::json!({
            "inviter_pubkey_fp": "fp",
            "inviter_peer_id": "x",
            "inviter_hostname": "x",
            "inviter_addr": "",
            "inviter_port": 12002,
            "mesh_ca_cert_pem": "",
            "mesh_id": "p",
            "code_hash": "h",
            "expires_at": 0,
        });
        let r: RequestOfferResult = serde_json::from_value(json).unwrap();
        assert!(r.code_plain.is_none());
        assert!(r.code_hint.is_none());
    }

    fn dummy_envelope_value() -> Value {
        // A structurally-valid SignedEnvelope: the three String fields are
        // present so `serde_json::from_value::<SignedEnvelope>` succeeds. The
        // signature is meaningless, but the unknown-method path is reached
        // before any verification, so it never gets checked.
        serde_json::json!({
            "payload": "{}",
            "signer_pubkey_b64": "AA==",
            "signature_b64": "AA==",
        })
    }

    fn test_peer() -> std::net::SocketAddr {
        "127.0.0.1:9999".parse().unwrap()
    }

    #[tokio::test]
    async fn dispatch_missing_params_is_internal_error() {
        let req = Request::new(1, MESH_OFFER_METHOD, None);
        let resp = dispatch(req, test_peer(), "own-id").await;
        let err = resp.error.expect("expected error");
        assert_eq!(err.code, -32603);
        assert!(
            err.message.contains("requires signed params"),
            "got: {}",
            err.message
        );
        assert_eq!(resp.id, Value::from(1));
    }

    #[tokio::test]
    async fn dispatch_unparseable_params_is_internal_error() {
        // A bare number is not a SignedEnvelope object.
        let req = Request::new(7, MESH_OFFER_METHOD, Some(Value::from(42)));
        let resp = dispatch(req, test_peer(), "own-id").await;
        let err = resp.error.expect("expected error");
        assert_eq!(err.code, -32603);
        assert!(
            err.message.contains("refused: malformed signed envelope"),
            "got: {}",
            err.message
        );
    }

    #[tokio::test]
    async fn dispatch_unknown_method_is_method_not_found() {
        let req = Request::new("abc", "mesh/does-not-exist", Some(dummy_envelope_value()));
        let resp = dispatch(req, test_peer(), "own-id").await;
        let err = resp.error.expect("expected error");
        assert_eq!(err.code, -32601);
        assert!(
            err.message.contains("mesh/does-not-exist"),
            "got: {}",
            err.message
        );
        assert_eq!(resp.id, Value::from("abc"));
    }

    #[test]
    fn value_response_ok_serializes_body() {
        let ack = OfferAck {
            code_hint: Some("AB".into()),
        };
        let resp = value_response(Value::from(5), &ack);
        assert!(!resp.is_error());
        assert_eq!(resp.id, Value::from(5));
        let result = resp.result.expect("expected result");
        assert_eq!(result["code_hint"], Value::from("AB"));
    }

    #[test]
    fn value_response_ok_preserves_null_id() {
        let ack = OfferAck { code_hint: None };
        let resp = value_response(Value::Null, &ack);
        assert!(!resp.is_error());
        let result = resp.result.expect("expected result");
        assert!(result["code_hint"].is_null());
    }

    #[test]
    fn request_offer_result_roundtrip_with_code_plain() {
        let r = RequestOfferResult {
            inviter_pubkey_fp: "fp".into(),
            inviter_peer_id: "x".into(),
            inviter_hostname: "x".into(),
            inviter_addr: String::new(),
            inviter_port: 12002,
            mesh_ca_cert_pem: String::new(),
            mesh_id: "p".into(),
            code_hash: "h".into(),
            expires_at: 0,
            inviter_display_name: None,
            code_hint: Some("AB".into()),
            code_plain: Some("ABCDEF".into()),
            inviter_addrs: vec!["10.0.0.1".into(), "100.64.0.1".into()],
        };
        let v = serde_json::to_value(&r).unwrap();
        let back: RequestOfferResult = serde_json::from_value(v).unwrap();
        assert_eq!(back.code_plain.as_deref(), Some("ABCDEF"));
        assert_eq!(back.inviter_addrs, vec!["10.0.0.1", "100.64.0.1"]);
    }

    // ── serialize-shape guards (assert on serialized strings) ────────────────

    #[test]
    fn offer_ack_serializes_null_code_hint() {
        let ack = OfferAck { code_hint: None };
        let s = serde_json::to_string(&ack).unwrap();
        assert_eq!(s, r#"{"code_hint":null}"#);
    }

    #[test]
    fn offer_ack_serializes_populated_code_hint() {
        let ack = OfferAck {
            code_hint: Some("AB".into()),
        };
        let s = serde_json::to_string(&ack).unwrap();
        assert_eq!(s, r#"{"code_hint":"AB"}"#);
    }

    #[test]
    fn join_confirm_result_serializes_all_fields() {
        let r = JoinConfirmResult {
            client_cert_pem: "CLIENT".into(),
            server_cert_pem: "SERVER".into(),
            ca_cert_pem: "CA".into(),
            inviter_peer_id: "host-g".into(),
            mesh_id: "p1".into(),
        };
        let s = serde_json::to_string(&r).unwrap();
        assert!(s.contains(r#""client_cert_pem":"CLIENT""#));
        assert!(s.contains(r#""server_cert_pem":"SERVER""#));
        assert!(s.contains(r#""ca_cert_pem":"CA""#));
        assert!(s.contains(r#""inviter_peer_id":"host-g""#));
        assert!(s.contains(r#""mesh_id":"p1""#));
    }

    #[test]
    fn refresh_cert_bootstrap_result_serializes_all_fields() {
        let r = RefreshCertBootstrapResult {
            client_cert_pem: "C".into(),
            server_cert_pem: "S".into(),
            ca_cert_pem: "A".into(),
        };
        let s = serde_json::to_string(&r).unwrap();
        assert_eq!(
            s,
            r#"{"client_cert_pem":"C","server_cert_pem":"S","ca_cert_pem":"A"}"#
        );
    }

    #[test]
    fn refresh_cert_bootstrap_body_deserializes() {
        let json = r#"{"joiner_hostname":"xyz789","csr_client_pem":"CC","csr_server_pem":"SS"}"#;
        let body: RefreshCertBootstrapBody = serde_json::from_str(json).unwrap();
        assert_eq!(body.joiner_hostname, "xyz789");
        assert_eq!(body.csr_client_pem, "CC");
        assert_eq!(body.csr_server_pem, "SS");
    }

    #[test]
    fn offer_body_defaults_inviter_addrs_empty() {
        let json = r#"{
            "inviter_peer_id":"abc","inviter_hostname":"abc123",
            "inviter_addr":"10.0.0.1","inviter_port":12002,
            "mesh_ca_cert_pem":"","mesh_id":"p1","code_hash":"h","expires_at":0
        }"#;
        let body: OfferBody = serde_json::from_str(json).unwrap();
        assert!(body.inviter_addrs.is_empty());
    }

    #[test]
    fn offer_body_parses_inviter_addrs_list() {
        let json = r#"{
            "inviter_peer_id":"abc","inviter_hostname":"abc123",
            "inviter_addr":"10.0.0.1","inviter_port":12002,
            "mesh_ca_cert_pem":"","mesh_id":"p1","code_hash":"h","expires_at":0,
            "inviter_addrs":["10.0.0.1","100.64.0.1"]
        }"#;
        let body: OfferBody = serde_json::from_str(json).unwrap();
        assert_eq!(body.inviter_addrs, vec!["10.0.0.1", "100.64.0.1"]);
    }

    // ── value_response ───────────────────────────────────────────────────────

    #[test]
    fn value_response_wraps_ok_result() {
        let ack = OfferAck {
            code_hint: Some("AB".into()),
        };
        let resp = value_response(Value::from(7u64), &ack);
        assert!(!resp.is_error());
        assert!(resp.error.is_none());
        let s = serde_json::to_string(&resp).unwrap();
        assert!(s.contains(r#""result":{"code_hint":"AB"}"#));
        assert!(s.contains(r#""id":7"#));
    }

    // ── envelope sign / verify + fingerprint ─────────────────────────────────

    #[test]
    fn signed_offer_body_roundtrips_and_fp_is_deterministic() {
        let dir = tempfile::tempdir().unwrap();
        let key = utils::pki::load_or_init_bootstrap_key(dir.path()).unwrap();
        let body = OfferBody {
            inviter_peer_id: "abc".into(),
            inviter_hostname: "abc123".into(),
            inviter_addr: "10.0.0.1".into(),
            inviter_port: 12002,
            mesh_ca_cert_pem: String::new(),
            mesh_id: "p1".into(),
            code_hash: "h".into(),
            expires_at: 0,
            inviter_display_name: None,
            code_plain: None,
            inviter_addrs: vec![],
        };
        let env = utils::pki::sign_envelope(&key, &body).unwrap();
        let (back, vk): (OfferBody, _) = utils::pki::verify_envelope(&env).unwrap();
        assert_eq!(back.inviter_peer_id, "abc");
        assert_eq!(back.mesh_id, "p1");
        let fp = utils::pki::bootstrap_pubkey_fingerprint(&vk);
        let fp_direct = utils::pki::bootstrap_pubkey_fingerprint(&key.verifying_key());
        assert_eq!(fp, fp_direct);
        assert!(!fp.is_empty());
    }

    #[test]
    fn tampered_envelope_fails_verification() {
        let dir = tempfile::tempdir().unwrap();
        let key = utils::pki::load_or_init_bootstrap_key(dir.path()).unwrap();
        let body = OfferBody {
            inviter_peer_id: "abc".into(),
            inviter_hostname: "abc123".into(),
            inviter_addr: "10.0.0.1".into(),
            inviter_port: 12002,
            mesh_ca_cert_pem: String::new(),
            mesh_id: "p1".into(),
            code_hash: "h".into(),
            expires_at: 0,
            inviter_display_name: None,
            code_plain: None,
            inviter_addrs: vec![],
        };
        let mut env = utils::pki::sign_envelope(&key, &body).unwrap();
        env.payload.push_str("tampered");
        let res: Result<(OfferBody, _)> = utils::pki::verify_envelope(&env);
        assert!(res.is_err());
    }

    // ── dispatch guard branches (no DB / network required) ───────────────────

    #[tokio::test]
    async fn dispatch_rejects_missing_params() {
        let req = Request::new(1u64, MESH_OFFER_METHOD, None);
        let resp = dispatch(req, test_peer(), "own-id").await;
        let err = resp.error.expect("error expected");
        assert_eq!(err.code, -32603);
        assert!(err.message.contains("requires signed params"));
    }

    #[tokio::test]
    async fn dispatch_rejects_unparseable_params() {
        // An empty object is not a valid SignedEnvelope (missing fields).
        let params = serde_json::to_value(serde_json::Map::new()).unwrap();
        let req = Request::new(1u64, MESH_OFFER_METHOD, Some(params));
        let resp = dispatch(req, test_peer(), "own-id").await;
        let err = resp.error.expect("error expected");
        assert_eq!(err.code, -32603);
        assert!(err.message.contains("malformed signed envelope"));
    }

    #[tokio::test]
    async fn dispatch_unknown_method_returns_method_not_found() {
        // A structurally valid SignedEnvelope parses fine; the method routing
        // then rejects an unsupported method before any verification/DB work.
        let env = SignedEnvelope {
            payload: "{}".into(),
            signer_pubkey_b64: String::new(),
            signature_b64: String::new(),
            binding: None,
        };
        let params = serde_json::to_value(&env).unwrap();
        let req = Request::new(1u64, "mesh/does-not-exist", Some(params));
        let resp = dispatch(req, test_peer(), "own-id").await;
        let err = resp.error.expect("error expected");
        assert_eq!(err.code, -32601);
        assert!(err.message.contains("not supported"));
    }

    // ── dispatch: each real method returns an internal error when the
    //    signed envelope fails verification (empty signer). None of these
    //    reach the DB — verification bails first. ──────────────────────────────

    fn unverifiable_envelope_params() -> Value {
        // Structurally valid SignedEnvelope but the signer/signature are empty,
        // so verify_envelope fails at base64/key parsing before any DB work.
        let env = SignedEnvelope {
            payload: "{}".into(),
            signer_pubkey_b64: String::new(),
            signature_b64: String::new(),
            binding: None,
        };
        serde_json::to_value(&env).unwrap()
    }

    #[test]
    fn bootstrap_refusal_reaches_the_peer_and_local_detail_does_not() {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        let e = refuse_taken_joiner_id(&conn, "self-id", "fp", "self-id").unwrap_err();
        assert_eq!(
            peer_facing_error(MESH_OFFER_METHOD, &e).message,
            "internal error: join refused: self-id is this system's own id"
        );
        let local = anyhow::anyhow!("open /var/lib/orca/pki/mesh-ca.key.pem").context("load CA");
        let msg = peer_facing_error(MESH_OFFER_METHOD, &local).message;
        assert!(!msg.contains("/var"), "got: {msg}");
    }

    #[tokio::test]
    async fn dispatch_join_confirm_bad_envelope_is_internal_error() {
        let req = Request::new(
            1u64,
            MESH_JOIN_CONFIRM_METHOD,
            Some(unverifiable_envelope_params()),
        );
        let resp = dispatch(req, test_peer(), "own-id").await;
        let err = resp.error.expect("error expected");
        assert_eq!(err.code, -32603);
        assert_eq!(
            err.message,
            format!("internal error: {MESH_JOIN_CONFIRM_METHOD} failed")
        );
    }

    #[tokio::test]
    async fn dispatch_request_offer_bad_envelope_is_internal_error() {
        let req = Request::new(
            1u64,
            MESH_REQUEST_OFFER_METHOD,
            Some(unverifiable_envelope_params()),
        );
        let resp = dispatch(req, test_peer(), "own-id").await;
        let err = resp.error.expect("error expected");
        assert_eq!(err.code, -32603);
        assert_eq!(
            err.message,
            format!("internal error: {MESH_REQUEST_OFFER_METHOD} failed")
        );
    }

    #[tokio::test]
    async fn dispatch_refresh_cert_bootstrap_bad_envelope_is_internal_error() {
        // Either this host lacks the mesh CA key (ensure! bails) or it has one
        // and verification of the empty-signer envelope fails — both are
        // internal errors, neither touches the mesh DB.
        let req = Request::new(
            1u64,
            MESH_REFRESH_CERT_BOOTSTRAP_METHOD,
            Some(unverifiable_envelope_params()),
        );
        let resp = dispatch(req, test_peer(), "own-id").await;
        let err = resp.error.expect("error expected");
        assert_eq!(err.code, -32603);
        assert_eq!(
            err.message,
            format!("internal error: {MESH_REFRESH_CERT_BOOTSTRAP_METHOD} failed")
        );
    }

    // ── handle_request_offer: fp-mismatch guard fires before any DB access ─────

    #[test]
    fn handle_request_offer_rejects_fp_mismatch() {
        let dir = tempfile::tempdir().unwrap();
        let key = utils::pki::load_or_init_bootstrap_key(dir.path()).unwrap();
        let body = RequestOfferBody {
            joiner_peer_id: "abc".into(),
            joiner_hostname: "abc123".into(),
            // Deliberately does NOT match the real signer fp.
            joiner_pubkey_fp: "fp-does-not-match".into(),
            joiner_display_name: None,
            joiner_mesh_port: None,
            join_token: None,
        };
        let env = utils::pki::sign_envelope(&key, &body).unwrap();
        let res = handle_request_offer(&env, test_peer());
        let err = res.expect_err("fp mismatch must be rejected");
        let msg = format!("{err:#}");
        assert!(msg.contains("does not match advertised joiner_pubkey_fp"));
        assert!(msg.contains("fp-does-not-match"));
    }

    // ── signed round-trips for the remaining bodies ───────────────────────────

    #[test]
    fn signed_join_confirm_body_roundtrips() {
        let dir = tempfile::tempdir().unwrap();
        let key = utils::pki::load_or_init_bootstrap_key(dir.path()).unwrap();
        let body = JoinConfirmBody {
            code: "ABC123".into(),
            joiner_hostname: "xyz789".into(),
            csr_client_pem: "CC".into(),
            csr_server_pem: "SS".into(),
            joiner_display_name: Some("host-h".into()),
        };
        let env = utils::pki::sign_envelope(&key, &body).unwrap();
        let (back, vk): (JoinConfirmBody, _) = utils::pki::verify_envelope(&env).unwrap();
        assert_eq!(back.code, "ABC123");
        assert_eq!(back.joiner_hostname, "xyz789");
        assert_eq!(back.joiner_display_name.as_deref(), Some("host-h"));
        assert!(!utils::pki::bootstrap_pubkey_fingerprint(&vk).is_empty());
    }

    #[test]
    fn signed_request_offer_body_roundtrips() {
        let dir = tempfile::tempdir().unwrap();
        let key = utils::pki::load_or_init_bootstrap_key(dir.path()).unwrap();
        let body = RequestOfferBody {
            joiner_peer_id: "abc".into(),
            joiner_hostname: "abc123".into(),
            joiner_pubkey_fp: "fp".into(),
            joiner_display_name: None,
            joiner_mesh_port: None,
            join_token: None,
        };
        let env = utils::pki::sign_envelope(&key, &body).unwrap();
        let (back, _vk): (RequestOfferBody, _) = utils::pki::verify_envelope(&env).unwrap();
        assert_eq!(back.joiner_peer_id, "abc");
        assert!(back.joiner_display_name.is_none());
    }

    #[test]
    fn envelope_signed_by_different_keys_have_distinct_fps() {
        let dir_a = tempfile::tempdir().unwrap();
        let dir_b = tempfile::tempdir().unwrap();
        let key_a = utils::pki::load_or_init_bootstrap_key(dir_a.path()).unwrap();
        let key_b = utils::pki::load_or_init_bootstrap_key(dir_b.path()).unwrap();
        let fp_a = utils::pki::bootstrap_pubkey_fingerprint(&key_a.verifying_key());
        let fp_b = utils::pki::bootstrap_pubkey_fingerprint(&key_b.verifying_key());
        assert_ne!(fp_a, fp_b);
    }

    #[test]
    fn envelope_with_wrong_signature_length_fails_verification() {
        let dir = tempfile::tempdir().unwrap();
        let key = utils::pki::load_or_init_bootstrap_key(dir.path()).unwrap();
        let body = JoinConfirmBody {
            code: "ABC123".into(),
            joiner_hostname: "xyz789".into(),
            csr_client_pem: String::new(),
            csr_server_pem: String::new(),
            joiner_display_name: None,
        };
        let mut env = utils::pki::sign_envelope(&key, &body).unwrap();
        // Corrupt the signature so base64 decodes but the bytes don't verify.
        env.signature_b64 = utils::pki::sign_envelope(&key, &"other")
            .unwrap()
            .signature_b64;
        let res: Result<(JoinConfirmBody, _)> = utils::pki::verify_envelope(&env);
        assert!(res.is_err());
    }

    // ── serialize-shape guards for request/offer bodies ───────────────────────

    #[test]
    fn request_offer_body_serializes_display_name_null_when_none() {
        let body = RequestOfferBody {
            joiner_peer_id: "abc".into(),
            joiner_hostname: "abc123".into(),
            joiner_pubkey_fp: "fp".into(),
            joiner_display_name: None,
            joiner_mesh_port: None,
            join_token: None,
        };
        let s = serde_json::to_string(&body).unwrap();
        assert!(s.contains(r#""joiner_pubkey_fp":"fp""#));
        assert!(s.contains(r#""joiner_display_name":null"#));
    }

    #[test]
    fn offer_body_serializes_optional_fields_null_when_none() {
        let body = OfferBody {
            inviter_peer_id: "abc".into(),
            inviter_hostname: "abc123".into(),
            inviter_addr: "10.0.0.1".into(),
            inviter_port: 12002,
            mesh_ca_cert_pem: String::new(),
            mesh_id: "p1".into(),
            code_hash: "h".into(),
            expires_at: 0,
            inviter_display_name: None,
            code_plain: None,
            inviter_addrs: vec![],
        };
        let s = serde_json::to_string(&body).unwrap();
        assert!(s.contains(r#""inviter_display_name":null"#));
        assert!(s.contains(r#""code_plain":null"#));
        assert!(s.contains(r#""inviter_addrs":[]"#));
    }

    // ── deserialize error branches (missing required fields) ───────────────────

    #[test]
    fn offer_body_missing_required_field_errors() {
        // Omits `inviter_port` — required (no serde default).
        let json = r#"{
            "inviter_peer_id":"abc","inviter_hostname":"abc123",
            "inviter_addr":"10.0.0.1",
            "mesh_ca_cert_pem":"","mesh_id":"p1","code_hash":"h","expires_at":0
        }"#;
        let res: std::result::Result<OfferBody, _> = serde_json::from_str(json);
        assert!(res.is_err());
    }

    #[test]
    fn join_confirm_body_missing_code_errors() {
        let json = r#"{"joiner_hostname":"xyz","csr_client_pem":"","csr_server_pem":""}"#;
        let res: std::result::Result<JoinConfirmBody, _> = serde_json::from_str(json);
        assert!(res.is_err());
    }

    #[test]
    fn request_offer_body_missing_fp_errors() {
        let json = r#"{"joiner_peer_id":"abc","joiner_hostname":"abc123"}"#;
        let res: std::result::Result<RequestOfferBody, _> = serde_json::from_str(json);
        assert!(res.is_err());
    }

    #[test]
    fn refresh_cert_bootstrap_body_missing_csr_errors() {
        let json = r#"{"joiner_hostname":"xyz789","csr_client_pem":"CC"}"#;
        let res: std::result::Result<RefreshCertBootstrapBody, _> = serde_json::from_str(json);
        assert!(res.is_err());
    }

    #[test]
    fn request_offer_result_defaults_inviter_addrs_empty() {
        let json = r#"{
            "inviter_pubkey_fp":"fp","inviter_peer_id":"x","inviter_hostname":"x",
            "inviter_addr":"","inviter_port":12002,"mesh_ca_cert_pem":"",
            "mesh_id":"p","code_hash":"h","expires_at":0
        }"#;
        let r: RequestOfferResult = serde_json::from_str(json).unwrap();
        assert!(r.inviter_addrs.is_empty());
        assert!(r.inviter_display_name.is_none());
    }

    // ── value_response error path (id preserved) ──────────────────────────────

    #[test]
    fn value_response_preserves_string_id_and_result_shape() {
        let r = JoinConfirmResult {
            client_cert_pem: "C".into(),
            server_cert_pem: "S".into(),
            ca_cert_pem: "A".into(),
            inviter_peer_id: "host-g".into(),
            mesh_id: "p1".into(),
        };
        let resp = value_response(Value::from("req-1"), &r);
        assert!(!resp.is_error());
        let s = serde_json::to_string(&resp).unwrap();
        assert!(s.contains(r#""id":"req-1""#));
        assert!(s.contains(r#""inviter_peer_id":"host-g""#));
    }

    // ── handle_offer: signed-envelope happy paths against an ephemeral DB ──────
    //
    // These reach the full offer-ingest body (ttl guard, source-IP fallback,
    // candidate-addr dedup, pending-offer insert) without
    // touching real mesh PKI: the signer key lives in a tempdir and the CA is
    // never consulted by `handle_offer` (only `verify_envelope` runs, keyed by
    // the in-test bootstrap key).

    fn mk_offer_body(expires_at: i64) -> OfferBody {
        OfferBody {
            inviter_peer_id: "inv-peer".into(),
            inviter_hostname: "invhost".into(),
            inviter_addr: "10.0.0.1".into(),
            inviter_port: 12002,
            mesh_ca_cert_pem: "CA-PEM".into(),
            mesh_id: "mesh-x".into(),
            code_hash: "hash-x".into(),
            expires_at,
            inviter_display_name: Some("Inviter Host".into()),
            code_plain: None,
            inviter_addrs: vec![],
        }
    }

    #[tokio::test]
    async fn handle_offer_stores_pending_and_dedups_candidate_addrs() {
        let dir = tempfile::tempdir().unwrap();
        let key = utils::pki::load_or_init_bootstrap_key(dir.path()).unwrap();
        let expected_fp = utils::pki::bootstrap_pubkey_fingerprint(&key.verifying_key());
        let tmp = tempfile::NamedTempFile::new().unwrap();
        db::with_db_path(tmp.path().to_path_buf(), async move {
            let mut body = mk_offer_body(utils::time::now_secs_since_epoch() + 3600);
            // Two duplicate self-advertised addrs plus a distinct inviter_addr:
            // the dedup loop must collapse to two entries, order preserved.
            body.inviter_addrs = vec!["10.0.0.2".into(), "10.0.0.2".into()];
            let env = utils::pki::sign_envelope(&key, &body).unwrap();
            let ack = handle_offer(&env, test_peer()).unwrap();
            assert!(ack.code_hint.is_none());

            let conn = db::open_default().unwrap();
            let offers = pdb::list_pending_offers(&conn, "in").unwrap();
            assert_eq!(offers.len(), 1);
            let o = &offers[0];
            assert_eq!(o.peer_pubkey_fp, expected_fp);
            // Non-empty inviter_addr is stored as the primary peer_addr.
            assert_eq!(o.peer_addr, "10.0.0.1");
            assert_eq!(o.peer_port, 12002);
            assert_eq!(o.mesh_id.as_deref(), Some("mesh-x"));
            assert_eq!(o.inviter_peer_id.as_deref(), Some("inv-peer"));
            // Candidate order: advertised addrs first (deduped), then inviter_addr.
            assert_eq!(o.candidate_addrs, vec!["10.0.0.2", "10.0.0.1"]);
        })
        .await;
    }

    #[tokio::test]
    async fn handle_offer_with_code_plain_never_auto_accepts() {
        let dir = tempfile::tempdir().unwrap();
        let key = utils::pki::load_or_init_bootstrap_key(dir.path()).unwrap();
        let tmp = tempfile::NamedTempFile::new().unwrap();
        db::with_db_path(tmp.path().to_path_buf(), async move {
            let mut body = mk_offer_body(utils::time::now_secs_since_epoch() + 3600);
            body.code_plain = Some("SECRET-CODE".into());
            let env = utils::pki::sign_envelope(&key, &body).unwrap();
            handle_offer(&env, test_peer()).unwrap();
            let conn = db::open_default().unwrap();
            let offers = pdb::list_pending_offers(&conn, "in").unwrap();
            assert_eq!(offers.len(), 1);
            assert!(offers[0].code_plain.is_none());
            assert!(pdb::list_peers(&conn).unwrap().is_empty());
        })
        .await;
    }

    #[tokio::test]
    async fn handle_offer_rejects_already_expired_offer() {
        let dir = tempfile::tempdir().unwrap();
        let key = utils::pki::load_or_init_bootstrap_key(dir.path()).unwrap();
        let tmp = tempfile::NamedTempFile::new().unwrap();
        db::with_db_path(tmp.path().to_path_buf(), async move {
            // expires_at strictly in the past → ttl <= 0 → bail.
            let body = mk_offer_body(utils::time::now_secs_since_epoch() - 10);
            let env = utils::pki::sign_envelope(&key, &body).unwrap();
            let err = handle_offer(&env, test_peer()).unwrap_err();
            assert!(
                format!("{err:#}").contains("offer already expired"),
                "got: {err:#}"
            );
            // Nothing persisted on the expired path.
            let conn = db::open_default().unwrap();
            assert!(pdb::list_pending_offers(&conn, "in").unwrap().is_empty());
        })
        .await;
    }

    #[tokio::test]
    async fn handle_offer_falls_back_to_source_ip_when_inviter_addr_empty() {
        let dir = tempfile::tempdir().unwrap();
        let key = utils::pki::load_or_init_bootstrap_key(dir.path()).unwrap();
        let tmp = tempfile::NamedTempFile::new().unwrap();
        db::with_db_path(tmp.path().to_path_buf(), async move {
            let mut body = mk_offer_body(utils::time::now_secs_since_epoch() + 3600);
            body.inviter_addr = String::new();
            body.inviter_addrs = vec![];
            let env = utils::pki::sign_envelope(&key, &body).unwrap();
            handle_offer(&env, test_peer()).unwrap();
            let conn = db::open_default().unwrap();
            let offers = pdb::list_pending_offers(&conn, "in").unwrap();
            // test_peer() is 127.0.0.1:9999 → the TLS source IP backfills addr.
            assert_eq!(offers[0].peer_addr, "127.0.0.1");
            assert_eq!(offers[0].candidate_addrs, vec!["127.0.0.1"]);
        })
        .await;
    }

    #[tokio::test]
    async fn dispatch_offer_valid_envelope_returns_ack_without_joining() {
        let dir = tempfile::tempdir().unwrap();
        let key = utils::pki::load_or_init_bootstrap_key(dir.path()).unwrap();
        let tmp = tempfile::NamedTempFile::new().unwrap();
        db::with_db_path(tmp.path().to_path_buf(), async move {
            let mut body = mk_offer_body(utils::time::now_secs_since_epoch() + 3600);
            body.code_plain = Some("AUTO-1".into());
            let env = utils::pki::sign_envelope(&key, &body).unwrap();
            let params = serde_json::to_value(&env).unwrap();
            let req = Request::new(1u64, MESH_OFFER_METHOD, Some(params));
            let resp = dispatch(req, test_peer(), "own-id").await;
            assert!(!resp.is_error(), "valid offer must succeed");
            let conn = db::open_default().unwrap();
            assert_eq!(pdb::list_pending_offers(&conn, "in").unwrap().len(), 1);
            assert!(pdb::list_peers(&conn).unwrap().is_empty());
        })
        .await;
    }

    // ── full success paths that need a real mesh CA on disk (HOME-scoped) ──────
    //
    // `handle_join_confirm`, `handle_request_offer`, and
    // `handle_refresh_cert_bootstrap` all resolve `pki_dir()` from `$HOME` and
    // sign/read against the mesh CA. We repoint HOME at a tempdir holding a real
    // CA, then drive each handler end to end
    // against an ephemeral DB via a current-thread runtime.

    // A canonical uuidv7 — `upsert_peer` rejects any non-uuidv7 peer id, so the
    // joiner CN doubles as the peer id and must be a real v7.
    const JOINER_UUID: &str = "019e7105-0000-7000-8000-0000000abc07";

    fn run_with_home<T>(with_ca: bool, body: impl FnOnce(&tokio::runtime::Runtime) -> T) -> T {
        let home = tempfile::tempdir().unwrap();
        let prev = std::env::var("HOME").ok();
        let prev_orca_home = std::env::var(contract::config::paths::ENV_ORCA_HOME).ok();
        // SAFETY: both vars are set for the closure's duration and restored
        // right after; callers are serialized via #[serial(env)].
        //
        // `$ORCA_HOME` is checked BEFORE `$HOME`, so isolating by `$HOME` alone
        // left an ambient `$ORCA_HOME` pointing every one of these tests at the
        // same dir — they passed alone and collided as a suite. Pin both.
        unsafe {
            std::env::set_var("HOME", home.path());
            std::env::set_var(
                contract::config::paths::ENV_ORCA_HOME,
                home.path().join(".orca"),
            );
        }
        let pki = pki_dir();
        std::fs::create_dir_all(&pki).unwrap();
        // `handle_request_offer` reads the local machine id; init the global
        // host identity once (idempotent OnceCell — later calls are no-ops).
        drop(system::host_identity::init(home.path()));
        if with_ca {
            utils::pki::init_mesh_ca(&pki, "host-inviter").unwrap();
        }
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let out = body(&rt);
        match prev {
            Some(v) => unsafe { std::env::set_var("HOME", v) },
            None => unsafe { std::env::remove_var("HOME") },
        }
        match prev_orca_home {
            Some(v) => unsafe { std::env::set_var(contract::config::paths::ENV_ORCA_HOME, v) },
            None => unsafe { std::env::remove_var(contract::config::paths::ENV_ORCA_HOME) },
        }
        out
    }

    #[test]
    #[serial_test::serial(env)]
    fn handle_request_offer_success_persists_outbound_offer() {
        let _env = system::test_env::snapshot();
        run_with_home(true, |rt| {
            let dir = tempfile::tempdir().unwrap();
            let key = utils::pki::load_or_init_bootstrap_key(dir.path()).unwrap();
            let fp = utils::pki::bootstrap_pubkey_fingerprint(&key.verifying_key());
            let body = RequestOfferBody {
                joiner_peer_id: "join-peer".into(),
                joiner_hostname: "joinhost".into(),
                joiner_pubkey_fp: fp.clone(),
                joiner_display_name: Some("Joiner Box".into()),
                joiner_mesh_port: None,
                join_token: Some("tok-ok".into()),
            };
            let env = utils::pki::sign_envelope(&key, &body).unwrap();
            let db_file = tempfile::NamedTempFile::new().unwrap();
            rt.block_on(db::with_db_path(db_file.path().to_path_buf(), async move {
                pdb::insert_join_token(&db::open_default().unwrap(), "tok-ok", 300).unwrap();
                let res = handle_request_offer(&env, test_peer()).unwrap();
                // Inviter echoes a non-empty bootstrap fp and mesh CA; its own
                // addr is blank (the joiner already dialed it).
                assert!(!res.inviter_pubkey_fp.is_empty());
                assert!(res.inviter_addr.is_empty());
                assert!(!res.mesh_ca_cert_pem.is_empty());
                assert!(res.code_plain.is_some());
                assert_eq!(res.code_hint.as_deref().map(str::len), Some(2));
                assert_eq!(
                    pdb::hash_code(res.code_plain.as_deref().unwrap()),
                    res.code_hash
                );

                let conn = db::open_default().unwrap();
                assert!(pdb::has_open_outbound_offer(&conn, &fp).unwrap());
                let offers = pdb::list_pending_offers(&conn, "out").unwrap();
                assert_eq!(offers.len(), 1);
                assert_eq!(offers[0].peer_pubkey_fp, fp);
            }));
        });
    }

    #[test]
    #[serial_test::serial(env)]
    fn handle_request_offer_rejects_duplicate_outbound_offer() {
        let _env = system::test_env::snapshot();
        run_with_home(true, |rt| {
            let dir = tempfile::tempdir().unwrap();
            let key = utils::pki::load_or_init_bootstrap_key(dir.path()).unwrap();
            let fp = utils::pki::bootstrap_pubkey_fingerprint(&key.verifying_key());
            let mk = |token: &str| {
                let body = RequestOfferBody {
                    joiner_peer_id: "join-peer".into(),
                    joiner_hostname: "joinhost".into(),
                    joiner_pubkey_fp: fp.clone(),
                    joiner_display_name: None,
                    joiner_mesh_port: None,
                    join_token: Some(token.into()),
                };
                utils::pki::sign_envelope(&key, &body).unwrap()
            };
            let (env1, env2) = (mk("tok-1"), mk("tok-2"));
            let db_file = tempfile::NamedTempFile::new().unwrap();
            rt.block_on(db::with_db_path(db_file.path().to_path_buf(), async move {
                let conn = db::open_default().unwrap();
                pdb::insert_join_token(&conn, "tok-1", 300).unwrap();
                pdb::insert_join_token(&conn, "tok-2", 300).unwrap();
                handle_request_offer(&env1, test_peer()).unwrap();
                // Second request for the same joiner fp must be rejected while
                // the first offer is still open.
                let err = handle_request_offer(&env2, test_peer()).unwrap_err();
                assert!(
                    format!("{err:#}").contains("already pending"),
                    "got: {err:#}"
                );
                assert!(!pdb::consume_join_token(&conn, "tok-2").unwrap());
            }));
        });
    }

    #[test]
    #[serial_test::serial(env)]
    fn handle_request_offer_tokenless_with_pending_offer_is_refused_by_token() {
        let _env = system::test_env::snapshot();
        run_with_home(true, |rt| {
            let dir = tempfile::tempdir().unwrap();
            let key = utils::pki::load_or_init_bootstrap_key(dir.path()).unwrap();
            let fp = utils::pki::bootstrap_pubkey_fingerprint(&key.verifying_key());
            let mk = |token: Option<&str>| {
                let body = RequestOfferBody {
                    joiner_peer_id: "join-peer".into(),
                    joiner_hostname: "joinhost".into(),
                    joiner_pubkey_fp: fp.clone(),
                    joiner_display_name: None,
                    joiner_mesh_port: None,
                    join_token: token.map(Into::into),
                };
                utils::pki::sign_envelope(&key, &body).unwrap()
            };
            let (env1, env2) = (mk(Some("tok-1")), mk(None));
            let db_file = tempfile::NamedTempFile::new().unwrap();
            rt.block_on(db::with_db_path(db_file.path().to_path_buf(), async move {
                let conn = db::open_default().unwrap();
                pdb::insert_join_token(&conn, "tok-1", 300).unwrap();
                handle_request_offer(&env1, test_peer()).unwrap();
                let err = handle_request_offer(&env2, test_peer()).unwrap_err();
                assert!(
                    format!("{err:#}").contains("join token is required"),
                    "got: {err:#}"
                );
            }));
        });
    }

    fn request_offer_refusal(token: Option<&str>, seed: Option<(&str, i64)>, replay: bool) {
        run_with_home(true, |rt| {
            let dir = tempfile::tempdir().unwrap();
            let key = utils::pki::load_or_init_bootstrap_key(dir.path()).unwrap();
            let fp = utils::pki::bootstrap_pubkey_fingerprint(&key.verifying_key());
            let body = RequestOfferBody {
                joiner_peer_id: "join-peer".into(),
                joiner_hostname: "joinhost".into(),
                joiner_pubkey_fp: fp.clone(),
                joiner_display_name: None,
                joiner_mesh_port: None,
                join_token: token.map(Into::into),
            };
            let env = utils::pki::sign_envelope(&key, &body).unwrap();
            let db_file = tempfile::NamedTempFile::new().unwrap();
            rt.block_on(db::with_db_path(db_file.path().to_path_buf(), async move {
                let conn = db::open_default().unwrap();
                if let Some((raw, ttl)) = seed {
                    pdb::insert_join_token(&conn, raw, ttl).unwrap();
                }
                if replay {
                    handle_request_offer(&env, test_peer()).unwrap();
                    pdb::delete_outbound_offers_by_addr(&conn, "127.0.0.1").unwrap();
                }
                let err = handle_request_offer(&env, test_peer()).unwrap_err();
                assert!(
                    format!("{err:#}").contains("join token is required"),
                    "got: {err:#}"
                );
                assert!(!pdb::has_open_outbound_offer(&conn, &fp).unwrap());
                if !replay {
                    assert!(pdb::list_discovery(&conn).unwrap().is_empty());
                }
            }));
        });
    }

    #[test]
    #[serial_test::serial(env)]
    fn handle_request_offer_without_token_is_refused() {
        let _env = system::test_env::snapshot();
        request_offer_refusal(None, None, false);
    }

    #[test]
    #[serial_test::serial(env)]
    fn handle_request_offer_with_forged_token_is_refused() {
        let _env = system::test_env::snapshot();
        request_offer_refusal(Some("forged"), Some(("real", 300)), false);
    }

    #[test]
    #[serial_test::serial(env)]
    fn handle_request_offer_with_expired_token_is_refused() {
        let _env = system::test_env::snapshot();
        request_offer_refusal(Some("stale"), Some(("stale", -1)), false);
    }

    #[test]
    #[serial_test::serial(env)]
    fn handle_request_offer_with_used_token_is_refused() {
        let _env = system::test_env::snapshot();
        request_offer_refusal(Some("once"), Some(("once", 300)), true);
    }

    #[test]
    #[serial_test::serial(env)]
    fn handle_request_offer_without_mesh_ca_errors() {
        let _env = system::test_env::snapshot();
        run_with_home(false, |rt| {
            let dir = tempfile::tempdir().unwrap();
            let key = utils::pki::load_or_init_bootstrap_key(dir.path()).unwrap();
            let fp = utils::pki::bootstrap_pubkey_fingerprint(&key.verifying_key());
            let body = RequestOfferBody {
                joiner_peer_id: "join-peer".into(),
                joiner_hostname: "joinhost".into(),
                joiner_pubkey_fp: fp,
                joiner_display_name: None,
                joiner_mesh_port: None,
                join_token: None,
            };
            let env = utils::pki::sign_envelope(&key, &body).unwrap();
            let db_file = tempfile::NamedTempFile::new().unwrap();
            rt.block_on(db::with_db_path(db_file.path().to_path_buf(), async move {
                let err = handle_request_offer(&env, test_peer()).unwrap_err();
                assert!(format!("{err:#}").contains("no mesh CA"), "got: {err:#}");
            }));
        });
    }

    #[test]
    #[serial_test::serial(env)]
    fn handle_join_confirm_signs_csrs_pins_peer_and_consumes_offer() {
        let _env = system::test_env::snapshot();
        run_with_home(true, |rt| {
            let dir = tempfile::tempdir().unwrap();
            let key = utils::pki::load_or_init_bootstrap_key(dir.path()).unwrap();
            let fp = utils::pki::bootstrap_pubkey_fingerprint(&key.verifying_key());
            let code = "PAIR-CODE-123";
            let (csr_client, _) =
                utils::pki::build_peer_csr(JOINER_UUID, PeerRole::Client).unwrap();
            let (csr_server, _) =
                utils::pki::build_peer_csr(JOINER_UUID, PeerRole::Server).unwrap();
            let body = JoinConfirmBody {
                code: code.into(),
                joiner_hostname: JOINER_UUID.into(),
                csr_client_pem: csr_client,
                csr_server_pem: csr_server,
                joiner_display_name: Some("Joiner Box".into()),
            };
            let env = utils::pki::sign_envelope(&key, &body).unwrap();
            let db_file = tempfile::NamedTempFile::new().unwrap();
            rt.block_on(db::with_db_path(db_file.path().to_path_buf(), async move {
                let conn = db::open_default().unwrap();
                // Plant the matching outbound offer the joiner is confirming.
                let offer_id = utils::id::new();
                let code_hash = pdb::hash_code(code);
                pdb::insert_pending_offer(
                    &conn,
                    pdb::NewPendingOffer {
                        offer_id: &offer_id,
                        direction: "out",
                        peer_pubkey_fp: &fp,
                        peer_hostname: "Joiner Box",
                        peer_addr: "192.0.2.87",
                        peer_port: 12002,
                        code_hash: &code_hash,
                        mesh_ca_cert_pem: None,
                        inviter_peer_id: Some("inv-peer-id"),
                        mesh_id: Some("mesh-z"),
                        ttl_secs: 3600,
                        code_plain: None,
                        candidate_addrs: &[],
                    },
                )
                .unwrap();

                let res = handle_join_confirm(&env).unwrap();
                assert!(res.client_cert_pem.contains("BEGIN CERTIFICATE"));
                assert!(res.server_cert_pem.contains("BEGIN CERTIFICATE"));
                assert!(res.ca_cert_pem.contains("BEGIN CERTIFICATE"));
                assert_eq!(res.inviter_peer_id, "inv-peer-id");
                assert_eq!(res.mesh_id, "mesh-z");

                // The joiner is now a member pinned to the signer fp…
                let peers = pdb::list_peers(&conn).unwrap();
                let p = peers
                    .iter()
                    .find(|p| p.peer_id == JOINER_UUID)
                    .expect("joiner peer row");
                assert_eq!(p.pubkey_fp.as_deref(), Some(fp.as_str()));
                assert_eq!(p.peer_addr, "192.0.2.87");
                // …and the pending offer has been consumed.
                assert!(pdb::list_pending_offers(&conn, "out").unwrap().is_empty());
            }));
        });
    }

    #[tokio::test]
    async fn refuse_taken_joiner_id_guards_own_and_other_members_ids() {
        let tmp = tempfile::NamedTempFile::new().unwrap();
        db::with_db_path(tmp.path().to_path_buf(), async {
            let conn = db::open_default().unwrap();
            let own = utils::id::new();
            let active = utils::id::new();
            let departed = utils::id::new();
            for id in [&active, &departed] {
                pdb::upsert_peer(
                    &conn,
                    pdb::PeerEndpoint {
                        peer_id: id,
                        hostname: "m",
                        addr: "10.0.0.2",
                        port: 12002,
                    },
                    Some("fp-other"),
                    "",
                )
                .unwrap();
            }
            pdb::mark_peer_departed(&conn, &departed).unwrap();

            let own_err = refuse_taken_joiner_id(&conn, &own, "fp-joiner", &own).unwrap_err();
            assert!(format!("{own_err}").contains("own id"), "got: {own_err}");
            for id in [&active, &departed] {
                let err = refuse_taken_joiner_id(&conn, id, "fp-joiner", &own).unwrap_err();
                assert!(
                    format!("{err}").contains("another mesh member"),
                    "got: {err}"
                );
            }
            let unpinned = utils::id::new();
            pdb::upsert_peer(
                &conn,
                pdb::PeerEndpoint {
                    peer_id: &unpinned,
                    hostname: "m",
                    addr: "10.0.0.3",
                    port: 12002,
                },
                None,
                "",
            )
            .unwrap();
            let err = refuse_taken_joiner_id(&conn, &unpinned, "fp-joiner", &own).unwrap_err();
            assert!(format!("{err}").contains("--action forget"), "got: {err}");
            refuse_taken_joiner_id(&conn, &active, "fp-other", &own).unwrap();
            refuse_taken_joiner_id(&conn, &utils::id::new(), "fp-joiner", &own).unwrap();
        })
        .await;
    }

    #[test]
    #[serial_test::serial(env)]
    fn handle_join_confirm_clears_stale_forget_tombstone() {
        let _env = system::test_env::snapshot();
        // A host re-joins under its stable machine_id after a prior mesh-forget.
        // The 30-day delete-tombstone on that id must be superseded by the
        // authenticated join-confirm, or the resurrection guard reaps the
        // re-paired row within one replication cycle.
        run_with_home(true, |rt| {
            let dir = tempfile::tempdir().unwrap();
            let key = utils::pki::load_or_init_bootstrap_key(dir.path()).unwrap();
            let fp = utils::pki::bootstrap_pubkey_fingerprint(&key.verifying_key());
            let code = "PAIR-CODE-456";
            let (csr_client, _) =
                utils::pki::build_peer_csr(JOINER_UUID, PeerRole::Client).unwrap();
            let (csr_server, _) =
                utils::pki::build_peer_csr(JOINER_UUID, PeerRole::Server).unwrap();
            let body = JoinConfirmBody {
                code: code.into(),
                joiner_hostname: JOINER_UUID.into(),
                csr_client_pem: csr_client,
                csr_server_pem: csr_server,
                joiner_display_name: None,
            };
            let env = utils::pki::sign_envelope(&key, &body).unwrap();
            let db_file = tempfile::NamedTempFile::new().unwrap();
            rt.block_on(db::with_db_path(db_file.path().to_path_buf(), async move {
                let conn = db::open_default().unwrap();
                // Precondition: this joiner was previously forgotten.
                pdb::write_forget_tombstone(&conn, JOINER_UUID).unwrap();
                assert!(
                    pdb::is_peer_forgotten(&conn, JOINER_UUID).unwrap(),
                    "precondition: joiner carries an active forget-tombstone"
                );
                let offer_id = utils::id::new();
                let code_hash = pdb::hash_code(code);
                pdb::insert_pending_offer(
                    &conn,
                    pdb::NewPendingOffer {
                        offer_id: &offer_id,
                        direction: "out",
                        peer_pubkey_fp: &fp,
                        peer_hostname: "Joiner Box",
                        peer_addr: "192.0.2.87",
                        peer_port: 12002,
                        code_hash: &code_hash,
                        mesh_ca_cert_pem: None,
                        inviter_peer_id: Some("inv-peer-id"),
                        mesh_id: Some("mesh-z"),
                        ttl_secs: 3600,
                        code_plain: None,
                        candidate_addrs: &[],
                    },
                )
                .unwrap();

                handle_join_confirm(&env).unwrap();

                // The tombstone is superseded: the joiner is no longer suppressed
                // and roster-sync/replication will keep its row.
                assert!(
                    !pdb::is_peer_forgotten(&conn, JOINER_UUID).unwrap(),
                    "join-confirm must clear the stale forget-tombstone"
                );
                assert!(
                    pdb::list_peers(&conn)
                        .unwrap()
                        .iter()
                        .any(|p| p.peer_id == JOINER_UUID),
                    "re-joined peer row is present"
                );
            }));
        });
    }

    #[test]
    #[serial_test::serial(env)]
    fn handle_join_confirm_without_matching_offer_errors() {
        let _env = system::test_env::snapshot();
        run_with_home(true, |rt| {
            let dir = tempfile::tempdir().unwrap();
            let key = utils::pki::load_or_init_bootstrap_key(dir.path()).unwrap();
            let (csr_client, _) =
                utils::pki::build_peer_csr(JOINER_UUID, PeerRole::Client).unwrap();
            let (csr_server, _) =
                utils::pki::build_peer_csr(JOINER_UUID, PeerRole::Server).unwrap();
            let body = JoinConfirmBody {
                code: "NO-SUCH-CODE".into(),
                joiner_hostname: JOINER_UUID.into(),
                csr_client_pem: csr_client,
                csr_server_pem: csr_server,
                joiner_display_name: None,
            };
            let env = utils::pki::sign_envelope(&key, &body).unwrap();
            let db_file = tempfile::NamedTempFile::new().unwrap();
            rt.block_on(db::with_db_path(db_file.path().to_path_buf(), async move {
                let err = handle_join_confirm(&env).unwrap_err();
                assert!(
                    format!("{err:#}").contains("no matching pending outbound offer"),
                    "got: {err:#}"
                );
            }));
        });
    }

    #[test]
    #[serial_test::serial(env)]
    fn handle_refresh_cert_bootstrap_signs_for_known_active_peer() {
        let _env = system::test_env::snapshot();
        run_with_home(true, |rt| {
            let dir = tempfile::tempdir().unwrap();
            let key = utils::pki::load_or_init_bootstrap_key(dir.path()).unwrap();
            let fp = utils::pki::bootstrap_pubkey_fingerprint(&key.verifying_key());
            let (csr_client, _) =
                utils::pki::build_peer_csr(JOINER_UUID, PeerRole::Client).unwrap();
            let (csr_server, _) =
                utils::pki::build_peer_csr(JOINER_UUID, PeerRole::Server).unwrap();
            // Sign a JSON payload matching RefreshCertBootstrapBody's shape —
            // the body type is Deserialize-only, so we can't sign the struct.
            let body = serde_json::json!({
                "joiner_hostname": JOINER_UUID,
                "csr_client_pem": csr_client,
                "csr_server_pem": csr_server,
            });
            let env = utils::pki::sign_bound_envelope(
                &key,
                &body,
                MESH_REFRESH_CERT_BOOTSTRAP_METHOD,
                JOINER_UUID,
                system::host_identity::machine_id(),
                &utils::id::new(),
                utils::time::now().unix_seconds(),
                60,
            )
            .unwrap();
            let db_file = tempfile::NamedTempFile::new().unwrap();
            rt.block_on(db::with_db_path(db_file.path().to_path_buf(), async move {
                let conn = db::open_default().unwrap();
                // The refreshing peer must already be a known, active member
                // whose pinned bootstrap fp matches the envelope signer.
                pdb::upsert_peer(
                    &conn,
                    pdb::PeerEndpoint {
                        peer_id: JOINER_UUID,
                        hostname: "Joiner",
                        addr: "192.0.2.87",
                        port: 12002,
                    },
                    Some(&fp),
                    "",
                )
                .unwrap();

                let res = handle_refresh_cert_bootstrap(&env, system::host_identity::machine_id())
                    .unwrap();
                assert!(res.client_cert_pem.contains("BEGIN CERTIFICATE"));
                assert!(res.server_cert_pem.contains("BEGIN CERTIFICATE"));
                assert!(res.ca_cert_pem.contains("BEGIN CERTIFICATE"));
            }));
        });
    }

    fn bound_bootstrap_refresh(
        key: &ed25519_dalek::SigningKey,
        receiver: &str,
        now: i64,
    ) -> SignedEnvelope {
        let (csr_client, _) = utils::pki::build_peer_csr(JOINER_UUID, PeerRole::Client).unwrap();
        let (csr_server, _) = utils::pki::build_peer_csr(JOINER_UUID, PeerRole::Server).unwrap();
        let body = serde_json::json!({
            "joiner_hostname": JOINER_UUID,
            "csr_client_pem": csr_client,
            "csr_server_pem": csr_server,
        });
        utils::pki::sign_bound_envelope(
            key,
            &body,
            MESH_REFRESH_CERT_BOOTSTRAP_METHOD,
            JOINER_UUID,
            receiver,
            &utils::id::new(),
            now,
            60,
        )
        .unwrap()
    }

    fn bootstrap_refresh_case(
        env: impl FnOnce(&ed25519_dalek::SigningKey) -> Vec<SignedEnvelope>,
    ) -> Vec<Result<RefreshCertBootstrapResult>> {
        run_with_home(true, |rt| {
            let dir = tempfile::tempdir().unwrap();
            let key = utils::pki::load_or_init_bootstrap_key(dir.path()).unwrap();
            let fp = utils::pki::bootstrap_pubkey_fingerprint(&key.verifying_key());
            let envs = env(&key);
            let db_file = tempfile::NamedTempFile::new().unwrap();
            rt.block_on(db::with_db_path(db_file.path().to_path_buf(), async move {
                let conn = db::open_default().unwrap();
                pdb::upsert_peer(
                    &conn,
                    pdb::PeerEndpoint {
                        peer_id: JOINER_UUID,
                        hostname: "Joiner",
                        addr: "192.0.2.87",
                        port: 12002,
                    },
                    Some(&fp),
                    "",
                )
                .unwrap();
                envs.iter()
                    .map(|e| handle_refresh_cert_bootstrap(e, system::host_identity::machine_id()))
                    .collect()
            }))
        })
    }

    fn err_text(r: &Result<RefreshCertBootstrapResult>) -> String {
        match r {
            Ok(_) => "accepted".into(),
            Err(e) => format!("{e:#}"),
        }
    }

    #[test]
    #[serial_test::serial(env)]
    fn bootstrap_refresh_bound_to_this_host_is_signed_once() {
        let _env = system::test_env::snapshot();
        let out = bootstrap_refresh_case(|key| {
            let env = bound_bootstrap_refresh(
                key,
                system::host_identity::machine_id(),
                utils::time::now().unix_seconds(),
            );
            vec![env.clone(), env]
        });
        assert!(out[0].is_ok(), "{}", err_text(&out[0]));
        assert!(
            err_text(&out[1]).contains("replay"),
            "{}",
            err_text(&out[1])
        );
    }

    #[test]
    #[serial_test::serial(env)]
    fn bootstrap_refresh_for_another_receiver_is_refused() {
        let _env = system::test_env::snapshot();
        let out = bootstrap_refresh_case(|key| {
            vec![bound_bootstrap_refresh(
                key,
                &utils::id::new(),
                utils::time::now().unix_seconds(),
            )]
        });
        assert!(
            err_text(&out[0]).contains("permission denied (ref "),
            "{}",
            err_text(&out[0])
        );
        assert!(
            !err_text(&out[0]).contains("another receiver"),
            "{}",
            err_text(&out[0])
        );
    }

    #[test]
    #[serial_test::serial(env)]
    fn an_expired_bootstrap_refresh_is_refused() {
        let _env = system::test_env::snapshot();
        let out = bootstrap_refresh_case(|key| {
            vec![bound_bootstrap_refresh(
                key,
                system::host_identity::machine_id(),
                utils::time::now().unix_seconds() - 3_600,
            )]
        });
        assert!(
            err_text(&out[0]).contains("permission denied (ref "),
            "{}",
            err_text(&out[0])
        );
        assert!(
            utils::pki::receiver_time_in(&err_text(&out[0])).is_some(),
            "{}",
            err_text(&out[0])
        );
    }

    #[test]
    #[serial_test::serial(env)]
    fn a_tampered_bootstrap_refresh_is_refused() {
        let _env = system::test_env::snapshot();
        let out = bootstrap_refresh_case(|key| {
            let mut tampered = bound_bootstrap_refresh(
                key,
                system::host_identity::machine_id(),
                utils::time::now().unix_seconds(),
            );
            let mut b = tampered.binding.clone().unwrap();
            b.expires_at += 1;
            tampered.binding = Some(b);
            vec![tampered]
        });
        assert!(
            err_text(&out[0]).contains("permission denied (ref "),
            "{}",
            err_text(&out[0])
        );
    }

    #[test]
    #[serial_test::serial(env)]
    fn unbound_bootstrap_refresh_is_refused_once_the_member_has_sent_bound() {
        let _env = system::test_env::snapshot();
        let out = bootstrap_refresh_case(|key| {
            let bound = || {
                bound_bootstrap_refresh(
                    key,
                    system::host_identity::machine_id(),
                    utils::time::now().unix_seconds(),
                )
            };
            let mut unbound = bound();
            unbound.binding = None;
            vec![unbound.clone(), bound(), unbound]
        });
        assert!(out[0].is_ok(), "legacy member: {}", err_text(&out[0]));
        assert!(out[1].is_ok(), "{}", err_text(&out[1]));
        assert!(
            err_text(&out[2]).contains("not bound"),
            "{}",
            err_text(&out[2])
        );
    }

    #[test]
    #[serial_test::serial(env)]
    fn handle_refresh_cert_bootstrap_without_ca_key_errors() {
        let _env = system::test_env::snapshot();
        run_with_home(false, |rt| {
            let dir = tempfile::tempdir().unwrap();
            let key = utils::pki::load_or_init_bootstrap_key(dir.path()).unwrap();
            let body = serde_json::json!({
                "joiner_hostname": JOINER_UUID,
                "csr_client_pem": "",
                "csr_server_pem": "",
            });
            let env = utils::pki::sign_envelope(&key, &body).unwrap();
            let db_file = tempfile::NamedTempFile::new().unwrap();
            rt.block_on(db::with_db_path(db_file.path().to_path_buf(), async move {
                let err = handle_refresh_cert_bootstrap(&env, system::host_identity::machine_id())
                    .unwrap_err();
                assert!(
                    format!("{err:#}").contains("does not have the mesh CA key"),
                    "got: {err:#}"
                );
            }));
        });
    }

    #[test]
    #[serial_test::serial(env)]
    fn handle_refresh_cert_bootstrap_rejects_unknown_signer() {
        let _env = system::test_env::snapshot();
        run_with_home(true, |rt| {
            let dir = tempfile::tempdir().unwrap();
            let key = utils::pki::load_or_init_bootstrap_key(dir.path()).unwrap();
            let (csr_client, _) =
                utils::pki::build_peer_csr(JOINER_UUID, PeerRole::Client).unwrap();
            let (csr_server, _) =
                utils::pki::build_peer_csr(JOINER_UUID, PeerRole::Server).unwrap();
            // Sign a JSON payload matching RefreshCertBootstrapBody's shape —
            // the body type is Deserialize-only, so we can't sign the struct.
            let body = serde_json::json!({
                "joiner_hostname": JOINER_UUID,
                "csr_client_pem": csr_client,
                "csr_server_pem": csr_server,
            });
            let env = utils::pki::sign_envelope(&key, &body).unwrap();
            let db_file = tempfile::NamedTempFile::new().unwrap();
            rt.block_on(db::with_db_path(db_file.path().to_path_buf(), async move {
                // No peer rows at all → signer fp is unknown.
                let err = handle_refresh_cert_bootstrap(&env, system::host_identity::machine_id())
                    .unwrap_err();
                assert!(
                    format!("{err:#}").contains("is not a known active peer"),
                    "got: {err:#}"
                );
            }));
        });
    }

    #[test]
    #[serial_test::serial(env)]
    fn handle_refresh_cert_bootstrap_rejects_peer_id_mismatch() {
        let _env = system::test_env::snapshot();
        run_with_home(true, |rt| {
            let dir = tempfile::tempdir().unwrap();
            let key = utils::pki::load_or_init_bootstrap_key(dir.path()).unwrap();
            let fp = utils::pki::bootstrap_pubkey_fingerprint(&key.verifying_key());
            let other_uuid = "019e7105-0000-7000-8000-0000000abc08";
            let (csr_client, _) =
                utils::pki::build_peer_csr(JOINER_UUID, PeerRole::Client).unwrap();
            let (csr_server, _) =
                utils::pki::build_peer_csr(JOINER_UUID, PeerRole::Server).unwrap();
            // Sign a JSON payload matching RefreshCertBootstrapBody's shape —
            // the body type is Deserialize-only, so we can't sign the struct.
            let body = serde_json::json!({
                "joiner_hostname": JOINER_UUID,
                "csr_client_pem": csr_client,
                "csr_server_pem": csr_server,
            });
            let env = utils::pki::sign_envelope(&key, &body).unwrap();
            let db_file = tempfile::NamedTempFile::new().unwrap();
            rt.block_on(db::with_db_path(db_file.path().to_path_buf(), async move {
                let conn = db::open_default().unwrap();
                // The peer pinned to this fp claims a DIFFERENT id than the body
                // asks certs for → the CN-binding guard must fire.
                pdb::upsert_peer(
                    &conn,
                    pdb::PeerEndpoint {
                        peer_id: other_uuid,
                        hostname: "Other",
                        addr: "192.0.2.87",
                        port: 12002,
                    },
                    Some(&fp),
                    "",
                )
                .unwrap();
                let err = handle_refresh_cert_bootstrap(&env, system::host_identity::machine_id())
                    .unwrap_err();
                assert!(
                    format!("{err:#}").contains("does not match joiner_hostname"),
                    "got: {err:#}"
                );
            }));
        });
    }
}

#[cfg(test)]
mod dialable_port_tests {
    use super::dialable_joiner_port;

    /// A reported listen port is used as-is.
    #[test]
    fn prefers_the_reported_listen_port() {
        assert_eq!(dialable_joiner_port(Some(12002)), 12002);
        assert_eq!(dialable_joiner_port(Some(9100)), 9100);
    }

    /// The regression this guards: every value below is what `peer.port()`
    /// handed us — an ephemeral TCP source port. Recording one made all 7 fleet
    /// hosts advertise a CLOSED port while :12002 was open on each, so peers
    /// dialled the dead port and flapped. None may survive as a dial target.
    #[test]
    fn rejects_ephemeral_source_ports_and_zero() {
        let observed = [32934u16, 55156, 32902, 53804, 60370, 54648, 34352];
        let fallback = dialable_joiner_port(None);
        for p in observed {
            assert_eq!(
                dialable_joiner_port(Some(p)),
                fallback,
                "ephemeral source port {p} must fall back to the canonical mesh port"
            );
        }
        assert_eq!(dialable_joiner_port(Some(0)), fallback);
    }

    /// An absent value (older peer build) falls back rather than failing, and the
    /// fallback is always a real, non-ephemeral port.
    #[test]
    fn missing_report_falls_back_to_a_sane_port() {
        let p = dialable_joiner_port(None);
        assert_ne!(p, 0);
        assert!(p < 32768, "fallback must not itself be ephemeral, got {p}");
    }
}
