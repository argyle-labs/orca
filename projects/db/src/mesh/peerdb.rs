use anyhow::Result;
use rusqlite::{Connection, OptionalExtension, params};

/// SHA-256 of a raw pairing code, hex-encoded (lowercase, 64 chars).
#[must_use]
pub fn hash_code(raw: &str) -> String {
    utils::hash::sha256_hex(raw.as_bytes())
}

use utils::time::now_secs_since_epoch as now_secs;

// ── mesh_discovery ────────────────────────────────────────────────────────────

/// One row per orca seen on the wire (mDNS or manual probe), keyed by
/// bootstrap pubkey fingerprint so IP/hostname churn doesn't fragment it.
#[derive(Debug, Clone, serde::Serialize)]
pub struct DiscoveryRow {
    pub pubkey_fp: String,
    pub candidate_id: String,
    pub peer_id: Option<String>,
    pub hostname: String,
    pub addr: String,
    pub port: u16,
    pub state: String,
    pub can_invite: bool,
    pub first_seen_at: i64,
    pub last_seen_at: i64,
}

#[derive(Debug, Clone, Copy)]
pub struct DiscoveredPeer<'a> {
    pub pubkey_fp: &'a str,
    pub peer_id: Option<&'a str>,
    pub hostname: &'a str,
    pub addr: &'a str,
    pub port: u16,
    pub state: &'a str,
    pub can_invite: bool,
}

pub fn upsert_discovery(conn: &Connection, peer: DiscoveredPeer<'_>) -> Result<()> {
    let DiscoveredPeer {
        pubkey_fp,
        peer_id,
        hostname,
        addr,
        port,
        state,
        can_invite,
    } = peer;
    let now = now_secs();
    // Evict stale rows for the same hostname carrying a different fp. A peer
    // that regenerates its bootstrap key (daemon reinstall, key rotation,
    // factory reset) advertises a new fp; the old row would otherwise live on
    // forever and the scheduler would keep dialing it and hitting
    // `pinned bootstrap pubkey mismatch`.
    conn.execute(
        "DELETE FROM mesh_discovery WHERE hostname = ? AND pubkey_fp <> ?",
        params![hostname, pubkey_fp],
    )?;
    // Also drop any stale outbound offers pinned to the evicted fp so the
    // scheduler stops retrying them.
    conn.execute(
        "DELETE FROM mesh_pending_offers
         WHERE direction = 'out' AND peer_hostname = ? AND peer_pubkey_fp <> ?",
        params![hostname, pubkey_fp],
    )?;
    conn.execute(
        "INSERT INTO mesh_discovery
             (pubkey_fp, candidate_id, peer_id, hostname, addr, port, state, can_invite, first_seen_at, last_seen_at)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
         ON CONFLICT(pubkey_fp) DO UPDATE SET
             peer_id      = COALESCE(excluded.peer_id, mesh_discovery.peer_id),
             hostname     = excluded.hostname,
             addr         = excluded.addr,
             port         = excluded.port,
             state        = excluded.state,
             can_invite   = excluded.can_invite,
             last_seen_at = excluded.last_seen_at",
        params![
            pubkey_fp,
            utils::id::new(),
            peer_id,
            hostname,
            addr,
            i64::from(port),
            state,
            i64::from(can_invite),
            now,
            now
        ],
    )?;
    Ok(())
}

pub fn evict_stale_self(conn: &Connection, hostname: &str, pubkey_fp: &str) -> Result<()> {
    conn.execute(
        "DELETE FROM mesh_discovery WHERE hostname = ? AND pubkey_fp <> ?",
        params![hostname, pubkey_fp],
    )?;
    Ok(())
}

pub fn list_discovery(conn: &Connection) -> Result<Vec<DiscoveryRow>> {
    let mut stmt = conn.prepare(
        "SELECT pubkey_fp, candidate_id, peer_id, hostname, addr, port, state, can_invite,
                first_seen_at, last_seen_at
         FROM mesh_discovery
         ORDER BY last_seen_at DESC",
    )?;
    let rows = stmt.query_map([], |r| {
        Ok(DiscoveryRow {
            pubkey_fp: r.get(0)?,
            candidate_id: r.get(1)?,
            peer_id: r.get(2)?,
            hostname: r.get(3)?,
            addr: r.get(4)?,
            port: u16::try_from(r.get::<_, i64>(5)?).unwrap_or_default(),
            state: r.get(6)?,
            can_invite: r.get::<_, i64>(7)? != 0,
            first_seen_at: r.get(8)?,
            last_seen_at: r.get(9)?,
        })
    })?;
    rows.collect::<rusqlite::Result<Vec<_>>>()
        .map_err(Into::into)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LegacyIdRow {
    pub table: &'static str,
    pub id: String,
    pub hostname: String,
    pub departed_at: Option<i64>,
    pub last_seen_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LegacyIdScan {
    Pending,
    Ready(Vec<LegacyIdRow>),
    Unreadable,
}

struct LegacyIdScanCache {
    answers_for: Option<std::path::PathBuf>,
    scan: LegacyIdScan,
}

fn same_database(conn: &Connection) -> Option<std::path::PathBuf> {
    let scanned = std::fs::canonicalize(conn.path()?).ok()?;
    crate::default_db_path()
        .ok()
        .filter(|default| std::fs::canonicalize(default).is_ok_and(|d| d == scanned))
}

static LEGACY_ID_SCAN: std::sync::LazyLock<std::sync::RwLock<Option<LegacyIdScanCache>>> =
    std::sync::LazyLock::new(std::sync::RwLock::default);

pub fn rescan_legacy_ids(conn: &Connection) {
    let scan = match list_legacy_id_rows(conn) {
        Ok(rows) => LegacyIdScan::Ready(rows),
        Err(e) => {
            tracing::warn!(error = %format!("{e:#}"), "mesh: scanning for non-UUIDv7 ids failed");
            LegacyIdScan::Unreadable
        }
    };
    *LEGACY_ID_SCAN
        .write()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(LegacyIdScanCache {
        answers_for: same_database(conn),
        scan,
    });
}

#[must_use]
pub fn cached_legacy_id_scan() -> LegacyIdScan {
    let db = crate::default_db_path().ok();
    if db.is_none() {
        return LegacyIdScan::Pending;
    }
    LEGACY_ID_SCAN
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .as_ref()
        .filter(|cache| cache.answers_for == db)
        .map_or(LegacyIdScan::Pending, |cache| cache.scan.clone())
}

pub fn list_legacy_id_rows(conn: &Connection) -> Result<Vec<LegacyIdRow>> {
    let mut legacy = legacy_id_rows_in(
        conn,
        "mesh_peers",
        "SELECT peer_id, peer_hostname, departed_at, last_seen_at FROM mesh_peers ORDER BY peer_id",
    )?;
    legacy.extend(legacy_id_rows_in(
        conn,
        "mesh_discovery",
        "SELECT peer_id, hostname, NULL, last_seen_at FROM mesh_discovery
         WHERE peer_id IS NOT NULL ORDER BY peer_id",
    )?);
    Ok(legacy)
}

fn legacy_id_rows_in(
    conn: &Connection,
    table: &'static str,
    sql: &str,
) -> Result<Vec<LegacyIdRow>> {
    let mut stmt = conn.prepare(sql)?;
    let rows = stmt.query_map([], |r| {
        Ok(LegacyIdRow {
            table,
            id: r.get(0)?,
            hostname: r.get(1)?,
            departed_at: r.get(2)?,
            last_seen_at: r.get(3)?,
        })
    })?;
    let mut legacy = Vec::new();
    for row in rows {
        let row = row?;
        if utils::id::is_valid(&row.id) && !utils::id::is_uuidv7(&row.id) {
            legacy.push(row);
        }
    }
    Ok(legacy)
}

pub fn list_unclaimed_discovery(conn: &Connection) -> Result<Vec<DiscoveryRow>> {
    Ok(list_discovery(conn)?
        .into_iter()
        .filter(|r| r.state == "unclaimed")
        .collect())
}

// ── mesh_pending_offers ───────────────────────────────────────────────────────

#[derive(Debug, Clone, serde::Serialize)]
pub struct PendingOffer {
    pub offer_id: String,
    pub direction: String, // "in" | "out"
    pub peer_pubkey_fp: String,
    pub peer_hostname: String,
    pub peer_addr: String,
    pub peer_port: u16,
    pub code_hash: String,
    pub mesh_ca_cert_pem: Option<String>,
    pub inviter_peer_id: Option<String>,
    pub mesh_id: Option<String>,
    pub expires_at: i64,
    pub created_at: i64,
    /// Plaintext pairing code — embedded on inbound offers only after the
    /// joiner's admin-issued join token is consumed.
    pub code_plain: Option<String>,
    /// The inviter's self-advertised reachable addresses (LAN v4/v6,
    /// tailscale). The joiner tries each, pinned to `peer_pubkey_fp`, for
    /// join-confirm — robust to the TLS source IP being a tunnel address.
    /// Empty for offers from pre-candidate-addr inviters (falls back to
    /// `peer_addr`).
    pub candidate_addrs: Vec<String>,
}

/// Serialize/parse the CSV storage form of `candidate_addrs`.
fn join_addrs(addrs: &[String]) -> String {
    addrs.join(",")
}
fn split_addrs(csv: &str) -> Vec<String> {
    csv.split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect()
}

#[derive(Clone, Copy)]
pub struct NewPendingOffer<'a> {
    pub offer_id: &'a str,
    pub direction: &'a str,
    pub peer_pubkey_fp: &'a str,
    pub peer_hostname: &'a str,
    pub peer_addr: &'a str,
    pub peer_port: u16,
    pub code_hash: &'a str,
    pub mesh_ca_cert_pem: Option<&'a str>,
    pub inviter_peer_id: Option<&'a str>,
    pub mesh_id: Option<&'a str>,
    pub ttl_secs: i64,
    pub code_plain: Option<&'a str>,
    pub candidate_addrs: &'a [String],
}

impl std::fmt::Debug for NewPendingOffer<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NewPendingOffer")
            .field("offer_id", &self.offer_id)
            .field("direction", &self.direction)
            .field("peer_pubkey_fp", &self.peer_pubkey_fp)
            .field("peer_hostname", &self.peer_hostname)
            .field("peer_addr", &self.peer_addr)
            .field("peer_port", &self.peer_port)
            .field("inviter_peer_id", &self.inviter_peer_id)
            .field("mesh_id", &self.mesh_id)
            .field("ttl_secs", &self.ttl_secs)
            .field("code_plain", &self.code_plain.map(|_| "<redacted>"))
            .field("candidate_addrs", &self.candidate_addrs)
            .finish_non_exhaustive()
    }
}

pub fn insert_pending_offer(conn: &Connection, offer: NewPendingOffer<'_>) -> Result<()> {
    let NewPendingOffer {
        offer_id,
        direction,
        peer_pubkey_fp,
        peer_hostname,
        peer_addr,
        peer_port,
        code_hash,
        mesh_ca_cert_pem,
        inviter_peer_id,
        mesh_id,
        ttl_secs,
        code_plain,
        candidate_addrs,
    } = offer;
    let now = now_secs();
    conn.execute(
        "INSERT INTO mesh_pending_offers
             (offer_id, direction, peer_pubkey_fp, peer_hostname, peer_addr, peer_port,
              code_hash, mesh_ca_cert_pem, inviter_peer_id, mesh_id, expires_at, created_at,
              code_plain, candidate_addrs)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        params![
            offer_id,
            direction,
            peer_pubkey_fp,
            peer_hostname,
            peer_addr,
            i64::from(peer_port),
            code_hash,
            mesh_ca_cert_pem,
            inviter_peer_id,
            mesh_id,
            now + ttl_secs,
            now,
            code_plain,
            join_addrs(candidate_addrs),
        ],
    )?;
    Ok(())
}

impl PendingOffer {
    fn from_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<Self> {
        Ok(Self {
            offer_id: r.get(0)?,
            direction: r.get(1)?,
            peer_pubkey_fp: r.get(2)?,
            peer_hostname: r.get(3)?,
            peer_addr: r.get(4)?,
            peer_port: u16::try_from(r.get::<_, i64>(5)?).unwrap_or_default(),
            code_hash: r.get(6)?,
            mesh_ca_cert_pem: r.get(7)?,
            inviter_peer_id: r.get(8)?,
            mesh_id: r.get(9)?,
            expires_at: r.get(10)?,
            created_at: r.get(11)?,
            code_plain: r.get(12).unwrap_or(None),
            candidate_addrs: r
                .get::<_, String>(13)
                .map(|s| split_addrs(&s))
                .unwrap_or_default(),
        })
    }
}

pub fn list_pending_offers(conn: &Connection, direction: &str) -> Result<Vec<PendingOffer>> {
    let now = now_secs();
    let mut stmt = conn.prepare(
        "SELECT offer_id, direction, peer_pubkey_fp, peer_hostname, peer_addr, peer_port,
                code_hash, mesh_ca_cert_pem, inviter_peer_id, mesh_id, expires_at, created_at,
                code_plain, candidate_addrs
         FROM mesh_pending_offers
         WHERE direction = ? AND expires_at >= ?
         ORDER BY created_at DESC",
    )?;
    let rows = stmt.query_map(params![direction, now], PendingOffer::from_row)?;
    rows.collect::<rusqlite::Result<Vec<_>>>()
        .map_err(Into::into)
}

pub fn find_pending_offer_by_code_any_expiry(
    conn: &Connection,
    code: &str,
) -> Result<Option<PendingOffer>> {
    let code_hash = hash_code(code);
    let row = conn
        .query_row(
            "SELECT offer_id, direction, peer_pubkey_fp, peer_hostname, peer_addr, peer_port,
                    code_hash, mesh_ca_cert_pem, inviter_peer_id, mesh_id, expires_at, created_at,
                    code_plain, candidate_addrs
             FROM mesh_pending_offers
             WHERE direction = 'in' AND code_hash = ?",
            params![code_hash],
            PendingOffer::from_row,
        )
        .optional()?;
    Ok(row)
}

pub fn find_pending_offer_by_code(conn: &Connection, code: &str) -> Result<Option<PendingOffer>> {
    let code_hash = hash_code(code);
    let now = now_secs();
    let row = conn
        .query_row(
            "SELECT offer_id, direction, peer_pubkey_fp, peer_hostname, peer_addr, peer_port,
                    code_hash, mesh_ca_cert_pem, inviter_peer_id, mesh_id, expires_at, created_at,
                    code_plain, candidate_addrs
             FROM mesh_pending_offers
             WHERE direction = 'in' AND code_hash = ? AND expires_at >= ?",
            params![code_hash, now],
            PendingOffer::from_row,
        )
        .optional()?;
    Ok(row)
}

/// Outbound side (inviter): verify code+pubkey match a pending outbound offer
/// and return the offer. Used by mesh/join-confirm before signing CSRs.
pub fn find_outbound_offer_by_code_and_fp(
    conn: &Connection,
    code: &str,
    peer_pubkey_fp: &str,
) -> Result<Option<PendingOffer>> {
    let code_hash = hash_code(code);
    let now = now_secs();
    let row = conn
        .query_row(
            "SELECT offer_id, direction, peer_pubkey_fp, peer_hostname, peer_addr, peer_port,
                    code_hash, mesh_ca_cert_pem, inviter_peer_id, mesh_id, expires_at, created_at,
                    code_plain, candidate_addrs
             FROM mesh_pending_offers
             WHERE direction = 'out'
               AND code_hash = ?
               AND peer_pubkey_fp = ?
               AND expires_at >= ?",
            params![code_hash, peer_pubkey_fp, now],
            PendingOffer::from_row,
        )
        .optional()?;
    Ok(row)
}

pub fn delete_pending_offer(conn: &Connection, offer_id: &str) -> Result<()> {
    conn.execute(
        "DELETE FROM mesh_pending_offers WHERE offer_id = ?",
        params![offer_id],
    )?;
    Ok(())
}

pub fn delete_outbound_offers_by_addr(conn: &Connection, addr: &str) -> Result<u32> {
    let n = conn.execute(
        "DELETE FROM mesh_pending_offers WHERE direction = 'out' AND peer_addr = ?",
        params![addr],
    )?;
    Ok(u32::try_from(n)?)
}

pub fn delete_outbound_offers_by_fp(conn: &Connection, peer_pubkey_fp: &str) -> Result<u32> {
    let n = conn.execute(
        "DELETE FROM mesh_pending_offers WHERE direction = 'out' AND peer_pubkey_fp = ?",
        params![peer_pubkey_fp],
    )?;
    Ok(u32::try_from(n)?)
}

/// True if we already have an open outbound offer to this peer fp. Used by
/// the auto-offer scheduler to avoid spamming a target.
pub fn has_open_outbound_offer(conn: &Connection, peer_pubkey_fp: &str) -> Result<bool> {
    let now = now_secs();
    let count: i64 = conn.query_row(
        "SELECT COUNT(*) FROM mesh_pending_offers
         WHERE direction = 'out' AND peer_pubkey_fp = ? AND expires_at >= ?",
        params![peer_pubkey_fp, now],
        |r| r.get(0),
    )?;
    Ok(count > 0)
}

pub fn insert_join_token(conn: &Connection, raw: &str, ttl_secs: i64) -> Result<i64> {
    let now = now_secs();
    let expires_at = now + ttl_secs;
    conn.execute(
        "INSERT INTO mesh_join_tokens (token_hash, expires_at, created_at) VALUES (?, ?, ?)",
        params![hash_code(raw), expires_at, now],
    )?;
    Ok(expires_at)
}

pub fn consume_join_token(conn: &Connection, raw: &str) -> Result<bool> {
    let now = now_secs();
    conn.execute(
        "DELETE FROM mesh_join_tokens WHERE expires_at < ?",
        params![now],
    )?;
    let n = conn.execute(
        "DELETE FROM mesh_join_tokens WHERE token_hash = ? AND expires_at >= ?",
        params![hash_code(raw), now],
    )?;
    Ok(n == 1)
}

// ── mesh_peers ────────────────────────────────────────────────────────────────

pub(crate) const PRIMARY_ROUTE: &str = "\
    SELECT peer_id, value FROM (\
        SELECT peer_id, value, ROW_NUMBER() OVER (\
            PARTITION BY peer_id ORDER BY \
            CASE kind \
                WHEN 'lan_v4' THEN 0 WHEN 'lan_v6' THEN 1 \
                WHEN 'tailscale_v4' THEN 2 WHEN 'tailscale_v6' THEN 3 ELSE 4 END, \
            value\
        ) AS rn FROM mesh_peer_addresses\
    ) WHERE rn = 1";

#[derive(Debug, Clone, serde::Serialize)]
pub struct PeerRow {
    pub peer_id: String,
    pub peer_hostname: String,
    /// Primary reachability address, DERIVED from the peer's `mesh_peer_addresses`
    /// routes (see [`PRIMARY_ROUTE`]) — no longer a stored `mesh_peers` column.
    /// Empty when the peer has no routes yet.
    pub peer_addr: String,
    pub peer_port: u16,
    pub pubkey_fp: Option<String>,
    pub first_seen_at: i64,
    pub last_seen_at: i64,
    pub departed_at: Option<i64>,
}

#[derive(Debug, Clone, Copy)]
pub struct PeerEndpoint<'a> {
    pub peer_id: &'a str,
    pub hostname: &'a str,
    pub addr: &'a str,
    pub port: u16,
}

pub fn upsert_peer(
    conn: &Connection,
    peer: PeerEndpoint<'_>,
    pubkey_fp: Option<&str>,
    ca_cert_pem: &str,
) -> Result<()> {
    let PeerEndpoint {
        peer_id,
        hostname: peer_hostname,
        addr: peer_addr,
        port: peer_port,
    } = peer;
    if !utils::id::is_uuidv7(peer_id) {
        anyhow::bail!(
            "refusing to persist peer identity {peer_id:?}: not a canonical uuidv7 (all ids must be uuidv7)"
        );
    }
    let now = now_secs();
    conn.execute(
        "INSERT INTO mesh_peers
             (peer_id, peer_hostname, peer_port, pubkey_fp, ca_cert_pem,
              first_seen_at, last_seen_at, departed_at)
         VALUES (?, ?, ?, ?, ?, ?, ?, NULL)
         ON CONFLICT(peer_id) DO UPDATE SET
             peer_hostname = excluded.peer_hostname,
             peer_port     = excluded.peer_port,
             pubkey_fp     = COALESCE(excluded.pubkey_fp, mesh_peers.pubkey_fp),
             last_seen_at  = excluded.last_seen_at,
             departed_at   = NULL",
        params![
            peer_id,
            peer_hostname,
            i64::from(peer_port),
            pubkey_fp,
            ca_cert_pem,
            now,
            now
        ],
    )?;
    if !peer_addr.is_empty() {
        crate::host_addressing::upsert_peer_address(
            conn,
            peer_id,
            addr_route_kind(peer_addr),
            peer_addr,
            "bootstrap",
        )?;
    }
    crate::mesh::roster_written();
    Ok(())
}

/// Classify a bare address into a `mesh_peer_addresses` route `kind`: `lan_v6`
/// when it carries a colon (an IPv6 literal), else `lan_v4`. An FQDN falls into
/// `lan_v4` — still dialable; ping refines the peer's channels afterward.
pub(crate) fn addr_route_kind(addr: &str) -> &'static str {
    if addr.contains(':') {
        "lan_v6"
    } else {
        "lan_v4"
    }
}

pub fn cleanup_unknown_stub_at(conn: &Connection, peer_addr: &str) -> Result<()> {
    let matches_addr =
        "EXISTS (SELECT 1 FROM mesh_peer_addresses a WHERE a.peer_id = 'unknown' AND a.value = ?)";
    let removed = conn.execute(
        &format!("DELETE FROM mesh_peers WHERE peer_id = 'unknown' AND {matches_addr}"),
        params![peer_addr],
    )?;
    if removed > 0 {
        crate::mesh::roster_written();
    }
    Ok(())
}

/// Fold a set of stale sibling `mesh_peers` rows into `canonical_id`, carrying
/// forward everything that must not be lost, then hard-delete the siblings
/// (their `mesh_peer_addresses` cascade). Every address record is copied over —
/// no reference or controller path is dropped. `pubkey_fp` is deliberately NOT taken from a
/// sibling: a stale row may pin an old bootstrap key, and the authoritative fp
/// is refreshed against `canonical_id` by roster-sync / the live handshake.
///
/// Caller guarantees the canonical row already exists. No-op on an empty set.
fn merge_peer_rows(conn: &Connection, canonical_id: &str, stale_ids: &[String]) -> Result<()> {
    if stale_ids.is_empty() {
        return Ok(());
    }
    let now = now_secs();
    let tx = conn.unchecked_transaction()?;
    for sib in stale_ids {
        if sib == canonical_id {
            continue;
        }
        tx.execute(
            "INSERT OR IGNORE INTO mesh_peer_addresses (peer_id, kind, value, source, last_seen_at)
             SELECT ?1, kind, value, source, last_seen_at
             FROM mesh_peer_addresses WHERE peer_id = ?2",
            params![canonical_id, sib],
        )?;
        tx.execute("DELETE FROM mesh_peers WHERE peer_id = ?", params![sib])?;
    }
    tx.execute(
        "UPDATE mesh_peers SET last_seen_at = ? WHERE peer_id = ?",
        params![now, canonical_id],
    )?;
    tx.commit()?;
    crate::mesh::roster_written();
    Ok(())
}

pub fn converge_peer_identity(conn: &Connection, peer_id: &str, peer_addr: &str) -> Result<u32> {
    // The pinned key of the row we just wrote. Address-based folding is ONLY
    // safe when a sibling shares this key — two DISTINCT hosts can transiently
    // present the same dial address (stale IPv6 / DHCP reuse / NAT), and folding
    // them by address alone fuses them into one Frankenstein identity (one
    // host's uuid carrying another's hostname/addresses/key). Locality is a
    // flag, never an identity: same address ≠ same host, but same key does.
    struct R {
        id: String,
        last_seen: i64,
    }
    let self_fp: Option<String> = conn
        .query_row(
            "SELECT pubkey_fp FROM mesh_peers WHERE peer_id = ?",
            params![peer_id],
            |r| r.get::<_, Option<String>>(0),
        )
        .optional()?
        .flatten();
    let mut cands: Vec<R> = Vec::new();
    {
        // `has_addr` = the peer carries `peer_addr` as one of its
        // `mesh_peer_addresses` routes (peer_addr is no longer a `mesh_peers`
        // column). Bound as ?1; an empty `peer_addr` matches nothing.
        let mut stmt = conn.prepare(
            "SELECT p.peer_id,
                    EXISTS(SELECT 1 FROM mesh_peer_addresses a
                           WHERE a.peer_id = p.peer_id AND a.value = ?1) AS has_addr,
                    p.pubkey_fp, p.last_seen_at
             FROM mesh_peers p
             WHERE p.departed_at IS NULL",
        )?;
        let rows = stmt.query_map(params![peer_addr], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, i64>(1)? != 0,
                r.get::<_, Option<String>>(2)?,
                r.get::<_, i64>(3)?,
            ))
        })?;
        for row in rows {
            let (id, has_addr, fp, last_seen) = row?;
            // Fold a sibling ONLY when it shares this address AND the identical
            // pinned key (both present and equal) — that is the same host under
            // a duplicate row. A different or missing key at the same address is
            // a different host (stale IPv6 / DHCP reuse / NAT); never fold it.
            // The self row matches here (its own address + key), so it is always
            // a candidate and becomes canonical when it wins the sort.
            let same_addr_same_key = !peer_addr.is_empty()
                && has_addr
                && matches!(
                    (self_fp.as_deref(), fp.as_deref()),
                    (Some(a), Some(b)) if a == b
                );
            if same_addr_same_key {
                cands.push(R { id, last_seen });
            }
        }
    }
    if cands.len() < 2 {
        return Ok(0);
    }
    cands.sort_by(|a, b| b.last_seen.cmp(&a.last_seen).then(a.id.cmp(&b.id)));
    let Some((newest, rest)) = cands.split_first() else {
        return Ok(0);
    };
    let canonical = newest.id.clone();
    let stale: Vec<String> = rest.iter().map(|r| r.id.clone()).collect();
    let n = u32::try_from(stale.len())?;
    merge_peer_rows(conn, &canonical, &stale)?;
    Ok(n)
}

pub fn dedup_same_identity_rows(conn: &Connection) -> Result<u32> {
    struct R {
        id: String,
        last_seen: i64,
    }
    let mut groups: std::collections::BTreeMap<(String, String), Vec<R>> =
        std::collections::BTreeMap::default();
    {
        // Group by (primary route, pinned key). The primary address is derived
        // from `mesh_peer_addresses` (see PRIMARY_ROUTE) — peers with no route
        // are excluded (INNER-equivalent via the `pa.value != ''` filter).
        let mut stmt = conn.prepare(&format!(
            "SELECT p.peer_id, pa.value, p.pubkey_fp, p.last_seen_at
             FROM mesh_peers p
             LEFT JOIN ({PRIMARY_ROUTE}) pa ON pa.peer_id = p.peer_id
             WHERE p.departed_at IS NULL AND p.pubkey_fp IS NOT NULL
               AND pa.value IS NOT NULL AND pa.value != ''"
        ))?;
        let rows = stmt.query_map([], |r| {
            let id: String = r.get(0)?;
            let addr: String = r.get(1)?;
            let fp: String = r.get(2)?;
            let last_seen: i64 = r.get(3)?;
            Ok(((addr, fp), id, last_seen))
        })?;
        for row in rows {
            let (key, id, last_seen) = row?;
            groups.entry(key).or_default().push(R { id, last_seen });
        }
    }

    let mut retired = 0u32;
    for (_key, mut group) in groups {
        if group.len() < 2 {
            continue;
        }
        group.sort_by(|a, b| b.last_seen.cmp(&a.last_seen).then(a.id.cmp(&b.id)));
        let Some((newest, rest)) = group.split_first() else {
            continue;
        };
        let canonical = newest.id.clone();
        let stale: Vec<String> = rest.iter().map(|r| r.id.clone()).collect();
        retired = retired.saturating_add(u32::try_from(stale.len())?);
        merge_peer_rows(conn, &canonical, &stale)?;
    }
    Ok(retired)
}

pub fn pinned_pubkey_fp(conn: &Connection, peer_id: &str) -> Result<Option<String>> {
    let fp = conn
        .query_row(
            "SELECT pubkey_fp FROM mesh_peers WHERE peer_id = ? AND departed_at IS NULL",
            params![peer_id],
            |r| r.get::<_, Option<String>>(0),
        )
        .optional()?
        .flatten();
    Ok(fp)
}

/// True if a `mesh_peers` row with this `peer_id` exists. Used by the
/// roster-sync loop to avoid double-counting newly-learned peers when an
/// upsert would otherwise be a silent no-op vs an actual insert.
pub fn peer_exists(conn: &Connection, peer_id: &str) -> Result<bool> {
    let exists: bool = conn
        .query_row(
            "SELECT 1 FROM mesh_peers WHERE peer_id = ?",
            params![peer_id],
            |_| Ok(true),
        )
        .optional()?
        .unwrap_or(false);
    Ok(exists)
}

pub fn peer_pubkey_fp_raw(conn: &Connection, peer_id: &str) -> Result<Option<Option<String>>> {
    let row = conn
        .query_row(
            "SELECT pubkey_fp FROM mesh_peers WHERE peer_id = ?",
            params![peer_id],
            |r| r.get::<_, Option<String>>(0),
        )
        .optional()?;
    Ok(row)
}

/// Record that `peer_id` has presented a server cert bound to its id. Local
/// to this host: each dialler pins what it has itself seen.
pub fn pin_peer_identity(conn: &Connection, peer_id: &str) -> Result<()> {
    conn.execute(
        "UPDATE mesh_peers SET identity_pinned_at = ? WHERE peer_id = ? AND identity_pinned_at IS NULL",
        params![now_secs(), peer_id],
    )?;
    Ok(())
}

/// Drop the pin so `peer_id` is accepted without an identity name again, e.g.
/// after it was renewed by a signer that predates identity names. `true` when
/// a pin was cleared.
pub fn unpin_peer_identity(conn: &Connection, peer_id: &str) -> Result<bool> {
    let n = conn.execute(
        "UPDATE mesh_peers SET identity_pinned_at = NULL WHERE peer_id = ? AND identity_pinned_at IS NOT NULL",
        params![peer_id],
    )?;
    Ok(n > 0)
}

pub fn is_peer_identity_pinned(conn: &Connection, peer_id: &str) -> Result<bool> {
    let v: Option<i64> = conn
        .query_row(
            "SELECT identity_pinned_at FROM mesh_peers WHERE peer_id = ?",
            params![peer_id],
            |r| r.get(0),
        )
        .optional()?
        .flatten();
    Ok(v.is_some())
}

pub fn list_peers(conn: &Connection) -> Result<Vec<PeerRow>> {
    let mut stmt = conn.prepare(&format!(
        "SELECT p.peer_id,
                COALESCE(d.hostname, p.peer_hostname) AS peer_hostname,
                COALESCE(pa.value, '') AS peer_addr, p.peer_port, p.pubkey_fp,
                p.first_seen_at, p.last_seen_at, p.departed_at
         FROM mesh_peers p
         LEFT JOIN ({PRIMARY_ROUTE}) pa ON pa.peer_id = p.peer_id
         LEFT JOIN mesh_discovery d ON d.addr = pa.value
         ORDER BY p.last_seen_at DESC"
    ))?;
    let rows = stmt.query_map([], |r| {
        Ok(PeerRow {
            peer_id: r.get(0)?,
            peer_hostname: r.get(1)?,
            peer_addr: r.get(2)?,
            peer_port: u16::try_from(r.get::<_, i64>(3)?).unwrap_or_default(),
            pubkey_fp: r.get(4)?,
            first_seen_at: r.get(5)?,
            last_seen_at: r.get(6)?,
            departed_at: r.get(7)?,
        })
    })?;
    rows.collect::<rusqlite::Result<Vec<_>>>()
        .map_err(Into::into)
}

pub fn mark_peer_departed(conn: &Connection, peer_id: &str) -> Result<()> {
    let now = now_secs();
    let updated = conn.execute(
        "UPDATE mesh_peers SET departed_at = ?, last_seen_at = ? WHERE peer_id = ?",
        params![now, now, peer_id],
    )?;
    if updated > 0 {
        crate::mesh::roster_written();
    }
    Ok(())
}

pub fn unmark_peer_departed(conn: &Connection, peer_id: &str) -> Result<bool> {
    let now = now_secs();
    let updated = conn.execute(
        "UPDATE mesh_peers SET departed_at = NULL, last_seen_at = ? WHERE peer_id = ? AND departed_at IS NOT NULL",
        params![now, peer_id],
    )?;
    if updated > 0 {
        crate::mesh::roster_written();
    }
    Ok(updated > 0)
}

pub fn forget_peer(conn: &Connection, peer_id: &str) -> Result<u32> {
    let tx = conn.unchecked_transaction()?;
    let peer_rows = tx.execute("DELETE FROM mesh_peers WHERE peer_id = ?", params![peer_id])?;
    let removed = peer_rows
        + tx.execute(
            "DELETE FROM mesh_discovery WHERE peer_id = ?",
            params![peer_id],
        )?
        + tx.execute(
            "DELETE FROM mesh_pending_offers WHERE inviter_peer_id = ?",
            params![peer_id],
        )?;
    write_forget_tombstone(&tx, peer_id)?;
    tx.commit()?;
    rescan_legacy_ids(conn);
    if peer_rows > 0 {
        crate::mesh::roster_written();
    }
    Ok(u32::try_from(removed).unwrap_or(u32::MAX))
}

/// Replicated entity/key-column under which a forgotten `peer_id` is tombstoned
/// in the command-log (see [`crate::replication_ops`]). The entity is the real
/// `mesh_peers` table so a merged tombstone's `apply_pending_deletes` also
/// physically evicts a resurrected row on any peer.
pub(crate) const PEER_TOMBSTONE_ENTITY: &str = "mesh_peers";
pub(crate) const PEER_TOMBSTONE_KEY_COL: &str = "peer_id";

/// Write the durable forget-tombstone for `peer_id`. Idempotent: LWW keyed by
/// `(entity, key_val)` in [`crate::replication_ops::note_delete`].
pub fn write_forget_tombstone(conn: &Connection, peer_id: &str) -> Result<()> {
    crate::replication_ops::note_delete(
        conn,
        PEER_TOMBSTONE_ENTITY,
        PEER_TOMBSTONE_KEY_COL,
        peer_id,
        utils::time::now_millis_since_epoch(),
    )
}

pub fn clear_forget_tombstone(conn: &Connection, peer_id: &str) -> Result<()> {
    crate::replication_ops::note_write(
        conn,
        PEER_TOMBSTONE_ENTITY,
        PEER_TOMBSTONE_KEY_COL,
        peer_id,
        utils::time::now_millis_since_epoch(),
    )
}

pub fn is_active_member(conn: &Connection, peer_id: &str) -> Result<bool> {
    Ok(peer_exists(conn, peer_id)?
        && !is_peer_departed(conn, peer_id)?
        && !is_peer_forgotten(conn, peer_id)?)
}

pub const MESH_NONCE_HORIZON_SECS: i64 = 900;
pub const MESH_NONCE_PRUNE_MARGIN_SECS: i64 = 300;
pub const MESH_NONCE_CAP: i64 = 100_000;
pub const MESH_NONCE_EXEC_CAP: i64 = 80_000;
pub const MESH_NONCE_SENDER_CAP: i64 = 10_000;
pub const MESH_EXEC_NONCE_METHOD: &str = "mesh/exec";
pub const MESH_PROMOTE_NONCE_METHOD: &str = "mesh/promote";

/// Record a single-use mesh nonce for `method` from `sender` until
/// `expires_at`. Returns false for a replay.
///
/// Bounded: nonces past `expires_at + MESH_NONCE_PRUNE_MARGIN_SECS` are pruned,
/// a nonce valid beyond [`MESH_NONCE_HORIZON_SECS`] is refused, and running
/// counters cap the store at [`MESH_NONCE_CAP`] overall,
/// [`MESH_NONCE_SENDER_CAP`] per sender and [`MESH_NONCE_EXEC_CAP`] for
/// `mesh/exec`, leaving headroom for credential methods.
#[derive(Debug, Clone, Copy)]
pub struct MeshNonce<'a> {
    pub method: &'a str,
    pub sender: &'a str,
    pub nonce: &'a str,
    pub expires_at: i64,
}

pub fn record_mesh_nonce(conn: &Connection, record: MeshNonce<'_>, now: i64) -> Result<bool> {
    let tx = conn.unchecked_transaction()?;
    let inserted = record_nonce_in(&tx, record, now)?;
    tx.commit()?;
    Ok(inserted)
}

fn nonce_count(conn: &Connection, scope: &str) -> Result<i64> {
    Ok(conn
        .query_row(
            "SELECT n FROM mesh_nonce_counts WHERE scope = ?1",
            params![scope],
            |r| r.get(0),
        )
        .optional()?
        .unwrap_or(0))
}

fn bump_nonce_count(conn: &Connection, scope: &str, by: i64) -> Result<()> {
    conn.execute(
        "INSERT INTO mesh_nonce_counts (scope, n) VALUES (?1, MAX(?2, 0))
         ON CONFLICT(scope) DO UPDATE SET n = MAX(n + ?2, 0)",
        params![scope, by],
    )?;
    Ok(())
}

fn nonce_scopes(method: &str, sender: &str) -> Vec<String> {
    let mut scopes = vec!["all".to_owned(), format!("sender:{sender}")];
    if method == MESH_EXEC_NONCE_METHOD {
        scopes.push("exec".to_owned());
    }
    scopes
}

fn prune_nonces(conn: &Connection, now: i64) -> Result<()> {
    let cutoff = now - MESH_NONCE_PRUNE_MARGIN_SECS;
    let expired: Vec<(String, String, i64)> = conn
        .prepare(
            "SELECT method, sender, COUNT(*) FROM mesh_seen_nonces
             WHERE expires_at <= ?1 GROUP BY method, sender",
        )?
        .query_map(params![cutoff], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
        .collect::<rusqlite::Result<_>>()?;
    for (method, sender, n) in &expired {
        for scope in nonce_scopes(method, sender) {
            bump_nonce_count(conn, &scope, -n)?;
        }
    }
    conn.execute(
        "DELETE FROM mesh_seen_nonces WHERE expires_at <= ?1",
        params![cutoff],
    )?;
    conn.execute("DELETE FROM mesh_nonce_counts WHERE n <= 0", [])?;
    Ok(())
}

fn record_nonce_in(conn: &Connection, record: MeshNonce<'_>, now: i64) -> Result<bool> {
    let MeshNonce {
        method,
        sender,
        nonce,
        expires_at,
    } = record;
    anyhow::ensure!(utils::id::is_uuidv7(nonce), "mesh nonce is not a UUIDv7");
    anyhow::ensure!(
        expires_at > now - MESH_NONCE_PRUNE_MARGIN_SECS
            && expires_at - now <= MESH_NONCE_HORIZON_SECS,
        "mesh nonce expiry is outside the replay window"
    );
    prune_nonces(conn, now)?;
    anyhow::ensure!(
        nonce_count(conn, "all")? < MESH_NONCE_CAP,
        "mesh nonce store is full; refusing until entries expire"
    );
    anyhow::ensure!(
        nonce_count(conn, &format!("sender:{sender}"))? < MESH_NONCE_SENDER_CAP,
        "mesh nonce store is full for sender {sender}; refusing until entries expire"
    );
    if method == MESH_EXEC_NONCE_METHOD {
        anyhow::ensure!(
            nonce_count(conn, "exec")? < MESH_NONCE_EXEC_CAP,
            "mesh nonce store is full for mesh/exec; refusing until entries expire"
        );
    }
    let inserted = conn.execute(
        "INSERT INTO mesh_seen_nonces (nonce, method, sender, expires_at) VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT(nonce) DO NOTHING",
        params![nonce, method, sender, expires_at],
    )? == 1;
    if inserted {
        for scope in nonce_scopes(method, sender) {
            bump_nonce_count(conn, &scope, 1)?;
        }
    }
    Ok(inserted)
}

/// True when `nonce` is a promotion grant this member consumed from `issuer`
/// and it has not been pruned.
pub fn consumed_promotion_from(conn: &Connection, issuer: &str, nonce: &str) -> Result<bool> {
    Ok(conn
        .query_row(
            "SELECT 1 FROM mesh_seen_nonces WHERE nonce = ?1 AND method = ?2 AND sender = ?3",
            params![nonce, MESH_PROMOTE_NONCE_METHOD, issuer],
            |_| Ok(()),
        )
        .optional()?
        .is_some())
}

pub fn is_peer_forgotten(conn: &Connection, peer_id: &str) -> Result<bool> {
    crate::replication_ops::is_deleted(
        conn,
        PEER_TOMBSTONE_ENTITY,
        peer_id,
        utils::time::now_millis_since_epoch(),
        crate::replication_ops::DEFAULT_TTL_MS,
    )
}

pub fn is_peer_departed(conn: &Connection, peer_id: &str) -> Result<bool> {
    let v: Option<i64> = conn
        .query_row(
            "SELECT departed_at FROM mesh_peers WHERE peer_id = ?",
            params![peer_id],
            |r| r.get(0),
        )
        .optional()?
        .flatten();
    Ok(v.is_some())
}

pub fn wipe_mesh_membership(conn: &Connection) -> Result<()> {
    let tx = conn.unchecked_transaction()?;
    tx.execute("DELETE FROM mesh_peers", [])?;
    tx.execute("DELETE FROM mesh_pending_offers", [])?;
    tx.execute("DELETE FROM mesh_discovery", [])?;
    tx.execute("DELETE FROM mesh_self", [])?;
    tx.commit()?;
    rescan_legacy_ids(conn);
    crate::mesh::roster_written();
    Ok(())
}

// ── mesh_self ─────────────────────────────────────────────────────────────────

pub fn set_secure(conn: &Connection, secure: bool) -> Result<()> {
    let now = now_secs();
    let tx = conn.unchecked_transaction()?;
    tx.execute(
        "INSERT INTO mesh_self (id, secure, set_at) VALUES (1, ?, ?)
         ON CONFLICT(id) DO UPDATE SET secure = excluded.secure, set_at = excluded.set_at",
        params![i64::from(secure), now],
    )?;
    if !secure {
        tx.execute(
            "INSERT INTO mesh_demotion (id, demoted_at) VALUES (1, ?1)
             ON CONFLICT(id) DO UPDATE SET demoted_at = excluded.demoted_at",
            params![now],
        )?;
    }
    tx.commit()?;
    Ok(())
}

#[derive(Debug, Clone, Copy)]
pub struct NewPromotionGrant<'a> {
    pub issuer: &'a str,
    pub nonce: &'a str,
    pub issued_at: i64,
    pub expires_at: i64,
}

pub fn consume_promotion_grant(
    conn: &Connection,
    grant: NewPromotionGrant<'_>,
    now: i64,
) -> Result<()> {
    let NewPromotionGrant {
        issuer,
        nonce,
        issued_at,
        expires_at,
    } = grant;
    let tx = conn.unchecked_transaction()?;
    let demoted_at: Option<i64> = tx
        .query_row(
            "SELECT demoted_at FROM mesh_demotion WHERE id = 1",
            [],
            |r| r.get(0),
        )
        .optional()?;
    if demoted_at.is_some_and(|d| issued_at <= d || now < d + (expires_at - issued_at)) {
        anyhow::bail!(
            "promotion to secure refused: the grant predates this member's last demotion or \
             arrived within one grant lifetime of it"
        );
    }
    if !record_nonce_in(
        &tx,
        MeshNonce {
            method: MESH_PROMOTE_NONCE_METHOD,
            sender: issuer,
            nonce,
            expires_at,
        },
        now,
    )? {
        return Err(contract::OrcaError::forbidden(contract::refusal::deny(
            "mesh.promote",
            "already used",
        ))
        .into());
    }
    tx.execute(
        "INSERT INTO mesh_self (id, secure, set_at) VALUES (1, 1, ?1)
         ON CONFLICT(id) DO UPDATE SET secure = 1, set_at = excluded.set_at",
        params![now],
    )?;
    tx.commit()?;
    Ok(())
}

pub fn get_mesh_id(conn: &Connection) -> Result<Option<String>> {
    let row = conn
        .query_row("SELECT mesh_id FROM mesh_self WHERE id = 1", [], |r| {
            r.get::<_, Option<String>>(0)
        })
        .optional()?;
    Ok(row.flatten())
}

pub fn get_ca_previous_expires_at(conn: &Connection) -> Result<Option<i64>> {
    let row: Option<Option<i64>> = conn
        .query_row(
            "SELECT ca_previous_expires_at FROM mesh_self WHERE id = 1",
            [],
            |r| r.get(0),
        )
        .optional()?;
    Ok(row.flatten())
}

pub fn set_ca_previous_expires_at(conn: &Connection, expires_at: Option<i64>) -> Result<()> {
    let now = now_secs();
    conn.execute(
        "INSERT INTO mesh_self (id, secure, ca_previous_expires_at, set_at)
         VALUES (1, 0, ?, ?)
         ON CONFLICT(id) DO UPDATE SET
             ca_previous_expires_at = excluded.ca_previous_expires_at,
             set_at = excluded.set_at",
        params![expires_at, now],
    )?;
    Ok(())
}

pub fn set_mesh_id(conn: &Connection, mesh_id: &str) -> Result<()> {
    let now = now_secs();
    conn.execute(
        "INSERT INTO mesh_self (id, secure, mesh_id, set_at) VALUES (1, 0, ?, ?)
         ON CONFLICT(id) DO UPDATE SET mesh_id = excluded.mesh_id, set_at = excluded.set_at",
        params![mesh_id, now],
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    fn test_conn() -> (TempDir, Connection) {
        let dir = tempfile::tempdir().expect("tempdir");
        let conn = crate::open_unencrypted(&dir.path().join("orca.db")).expect("open_unencrypted");
        (dir, conn)
    }

    // Canonical uuidv7 test identities (all ids MUST be uuidv7 — the legacy
    // `peer.`/`unclaimed.` prefix forms are retired). Distinct hosts get
    // distinct ids; a "duplicate row for the same host" is modeled as a second
    // uuidv7 sharing the same address + pinned key.
    const NODE_1: &str = "019e7105-0000-7000-8000-0000000f0001";
    const NODE_1_DUP: &str = "019e7105-0000-7000-8000-0000000f0002";
    const NAS_1: &str = "019e7105-0000-7000-8000-0000000a0001";
    const NAS_1_DUP: &str = "019e7105-0000-7000-8000-0000000a0002";
    const HOSTG: &str = "019e7105-0000-7000-8000-000000900001";
    const HOSTX: &str = "019e7105-0000-7000-8000-000000000011";
    const HOSTY: &str = "019e7105-0000-7000-8000-000000000012";
    const REAL: &str = "019e7105-0000-7000-8000-000000000021";

    /// Insert a legacy `"unknown"` stub row (a non-uuidv7 placeholder from
    /// rc.≤24) directly, bypassing the uuidv7 guard on `upsert_peer` — these
    /// rows can only pre-exist, never be freshly minted, and this exercises the
    /// cleanup path that retires them. Seeds a matching route so the
    /// address-based cleanup can find it.
    fn insert_legacy_unknown_stub(c: &Connection, addr: &str) {
        c.execute(
            "INSERT INTO mesh_peers (peer_id, peer_hostname, peer_port, ca_cert_pem,
                                    first_seen_at, last_seen_at)
             VALUES ('unknown', 'host-i', 12002, '', 0, 0)",
            [],
        )
        .unwrap();
        crate::host_addressing::upsert_peer_address(c, "unknown", "lan_v4", addr, "bootstrap")
            .unwrap();
    }

    #[test]
    fn every_roster_write_advances_the_roster_generation() {
        let (_d, c) = test_conn();
        let before = crate::mesh::roster_generation();
        upsert_peer(
            &c,
            PeerEndpoint {
                peer_id: NAS_1,
                hostname: "node-1",
                addr: "192.0.2.10",
                port: 12002,
            },
            None,
            "",
        )
        .unwrap();
        let joined = crate::mesh::roster_generation();
        assert!(joined > before);
        mark_peer_departed(&c, NAS_1).unwrap();
        let departed = crate::mesh::roster_generation();
        assert!(departed > joined);
        forget_peer(&c, NAS_1).unwrap();
        let forgotten = crate::mesh::roster_generation();
        assert!(forgotten > departed);
        wipe_mesh_membership(&c).unwrap();
        assert!(crate::mesh::roster_generation() > forgotten);
    }

    #[test]
    fn a_committed_write_outside_the_seam_advances_the_generation() {
        let (_d, c) = test_conn();
        upsert_peer(
            &c,
            PeerEndpoint {
                peer_id: NAS_1,
                hostname: "node-1",
                addr: "192.0.2.10",
                port: 12002,
            },
            None,
            "",
        )
        .unwrap();
        let before = crate::mesh::roster_generation();
        let tx = c.unchecked_transaction().unwrap();
        tx.execute(
            "UPDATE mesh_peers SET peer_hostname = 'nas-1' WHERE peer_id = ?1",
            params![NAS_1],
        )
        .unwrap();
        assert_eq!(crate::mesh::roster_generation(), before);
        tx.commit().unwrap();
        assert!(crate::mesh::roster_generation() > before);
    }

    #[test]
    fn a_recover_that_changes_nothing_leaves_the_generation_alone() {
        let (_d, c) = test_conn();
        upsert_peer(
            &c,
            PeerEndpoint {
                peer_id: NAS_1,
                hostname: "node-1",
                addr: "192.0.2.10",
                port: 12002,
            },
            None,
            "",
        )
        .unwrap();
        let before = crate::mesh::roster_generation();
        assert!(!unmark_peer_departed(&c, NAS_1).unwrap());
        assert_eq!(crate::mesh::roster_generation(), before);
        mark_peer_departed(&c, NAS_1).unwrap();
        let departed = crate::mesh::roster_generation();
        assert!(unmark_peer_departed(&c, NAS_1).unwrap());
        assert!(crate::mesh::roster_generation() > departed);
    }

    #[test]
    fn a_rolled_back_write_leaves_the_generation_alone() {
        let (_d, c) = test_conn();
        upsert_peer(
            &c,
            PeerEndpoint {
                peer_id: NAS_1,
                hostname: "node-1",
                addr: "192.0.2.10",
                port: 12002,
            },
            None,
            "",
        )
        .unwrap();
        let before = crate::mesh::roster_generation();
        let tx = c.unchecked_transaction().unwrap();
        tx.execute("DELETE FROM mesh_peers WHERE peer_id = ?1", params![NAS_1])
            .unwrap();
        tx.rollback().unwrap();
        assert_eq!(crate::mesh::roster_generation(), before);
    }

    #[test]
    fn forget_writes_durable_replicated_tombstone() {
        let (_d, c) = test_conn();
        forget_peer(&c, NAS_1).unwrap();
        // A `delete` op for (mesh_peers, peer_id) now exists in the command-log so
        // the eviction replicates and cannot be resurrected.
        let op: String = c
            .query_row(
                "SELECT op FROM replication_ops WHERE entity = 'mesh_peers' AND key_val = ?1",
                params![NAS_1],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(op, "delete");
        // The ingest gate reports the peer as forgotten.
        assert!(is_peer_forgotten(&c, NAS_1).unwrap());
        // An unrelated peer is unaffected.
        assert!(!is_peer_forgotten(&c, NODE_1).unwrap());
    }

    #[test]
    fn forget_tombstone_expires_after_ttl() {
        let (_d, c) = test_conn();
        write_forget_tombstone(&c, NAS_1).unwrap();
        // Within the TTL window the peer is suppressed.
        let now = utils::time::now_millis_since_epoch();
        assert!(
            crate::replication_ops::is_deleted(
                &c,
                "mesh_peers",
                NAS_1,
                now,
                crate::replication_ops::DEFAULT_TTL_MS
            )
            .unwrap()
        );
        // Once `now` moves past stamp + TTL, suppression lifts so a peer that
        // legitimately re-pairs (with a new identity) is not blocked forever.
        let future = now + crate::replication_ops::DEFAULT_TTL_MS + 1;
        assert!(
            !crate::replication_ops::is_deleted(
                &c,
                "mesh_peers",
                NAS_1,
                future,
                crate::replication_ops::DEFAULT_TTL_MS
            )
            .unwrap()
        );
    }

    #[test]
    fn clear_forget_tombstone_supersedes_delete() {
        let (_d, c) = test_conn();
        // A prior forget leaves a replicated delete-tombstone.
        write_forget_tombstone(&c, NAS_1).unwrap();
        assert!(is_peer_forgotten(&c, NAS_1).unwrap());
        // Re-admission on either side (inviter join-confirm / joiner accept)
        // supersedes it with an LWW upsert, so the resurrection guard no longer
        // reaps the peer and the clear propagates to peers still holding it.
        clear_forget_tombstone(&c, NAS_1).unwrap();
        assert!(!is_peer_forgotten(&c, NAS_1).unwrap());
        let op: String = c
            .query_row(
                "SELECT op FROM replication_ops WHERE entity = 'mesh_peers' AND key_val = ?1",
                params![NAS_1],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(op, "upsert");
        // No-op when no tombstone is present.
        clear_forget_tombstone(&c, NODE_1).unwrap();
        assert!(!is_peer_forgotten(&c, NODE_1).unwrap());
    }

    #[test]
    fn discovery_upsert_dedupes_by_fp() {
        let (_d, c) = test_conn();
        upsert_discovery(
            &c,
            DiscoveredPeer {
                pubkey_fp: "fp1",
                peer_id: Some("host-g"),
                hostname: "host-g",
                addr: "192.0.2.5",
                port: 12002,
                state: "unclaimed",
                can_invite: false,
            },
        )
        .unwrap();
        let first_candidate_id = list_discovery(&c).unwrap()[0].candidate_id.clone();
        upsert_discovery(
            &c,
            DiscoveredPeer {
                pubkey_fp: "fp1",
                peer_id: Some("host-g"),
                hostname: "host-g",
                addr: "192.0.2.6",
                port: 12002,
                state: "mesh:abc",
                can_invite: true,
            },
        )
        .unwrap();
        let rows = list_discovery(&c).unwrap();
        assert_eq!(rows.len(), 1);
        assert!(utils::id::is_uuidv7(&rows[0].candidate_id));
        assert_eq!(rows[0].candidate_id, first_candidate_id);
        assert_eq!(rows[0].addr, "192.0.2.6");
        assert_eq!(rows[0].state, "mesh:abc");
        assert!(rows[0].can_invite);
    }

    #[test]
    fn legacy_id_rows_list_every_non_v7_uuid_in_peers_and_discovery() {
        let (_d, c) = test_conn();
        let v4 = "f47ac10b-58cc-4372-a567-0e02b2c3d479";
        let v5 = "fa3fdf1c-fcf8-5d02-ad1b-b020e71620ac";
        let v7 = utils::id::new();
        let upper = v7.to_ascii_uppercase();
        let braced = format!("{{{v4}}}");
        c.execute(
            "INSERT INTO mesh_peers (peer_id, peer_hostname, ca_cert_pem, first_seen_at, last_seen_at, departed_at)
             VALUES (?1, 'old', '', 0, 40, 50), (?2, 'new', '', 0, 0, NULL),
                    ('not-a-uuid', 'named', '', 0, 0, NULL), (?3, 'shouty', '', 0, 7, NULL),
                    (?4, 'braced', '', 0, 8, NULL)",
            params![v4, v7, upper, braced],
        )
        .unwrap();
        c.execute(
            "INSERT INTO mesh_discovery
                 (pubkey_fp, candidate_id, peer_id, hostname, addr, port, state, can_invite, first_seen_at, last_seen_at)
             VALUES ('fp-old', ?1, ?2, 'old-disc', '192.0.2.9', 1, 'unclaimed', 0, 0, 9)",
            params![utils::id::new(), v5],
        )
        .unwrap();
        let row = |table, id: &str, hostname: &str, departed_at, last_seen_at| LegacyIdRow {
            table,
            id: id.to_owned(),
            hostname: hostname.to_owned(),
            departed_at,
            last_seen_at,
        };
        let mut expected = vec![
            row("mesh_peers", &upper, "shouty", None, 7),
            row("mesh_peers", &braced, "braced", None, 8),
            row("mesh_peers", v4, "old", Some(50), 40),
        ];
        expected.sort_by(|a, b| a.id.cmp(&b.id));
        expected.push(row("mesh_discovery", v5, "old-disc", None, 9));
        assert_eq!(list_legacy_id_rows(&c).unwrap(), expected);
        let db = c.path().map(std::path::PathBuf::from).unwrap();
        crate::with_thread_db_path(&db, || {
            assert_eq!(cached_legacy_id_scan(), LegacyIdScan::Pending);
            rescan_legacy_ids(&c);
            assert_eq!(cached_legacy_id_scan(), LegacyIdScan::Ready(expected));
            for id in [v4, v5, upper.as_str(), braced.as_str()] {
                assert_eq!(forget_peer(&c, id).unwrap(), 1, "{id}");
            }
            assert!(list_legacy_id_rows(&c).unwrap().is_empty());
            assert_eq!(
                cached_legacy_id_scan(),
                LegacyIdScan::Ready(Vec::new()),
                "a forget refreshes the cached scan"
            );
            let other = Connection::open_in_memory().unwrap();
            rescan_legacy_ids(&other);
            assert_eq!(
                cached_legacy_id_scan(),
                LegacyIdScan::Pending,
                "a scan of another database never answers for this one"
            );
        });
    }

    fn active_ids(c: &Connection) -> std::collections::HashSet<String> {
        list_peers(c)
            .unwrap()
            .into_iter()
            .filter(|r| r.departed_at.is_none())
            .map(|r| r.peer_id)
            .collect()
    }

    #[test]
    fn converge_never_fuses_distinct_hosts_sharing_an_address() {
        let (_d, c) = test_conn();
        let node_2 = "019e7105-5f48-7b22-beba-525ada45ac37";
        let nas_2 = "019f9cab-a9c9-7352-a9e8-2d05d0545340";
        upsert_peer(
            &c,
            PeerEndpoint {
                peer_id: node_2,
                hostname: "node-2",
                addr: "192.0.2.6",
                port: 12002,
            },
            Some("fp-node-2"),
            "ca",
        )
        .unwrap();
        upsert_peer(
            &c,
            PeerEndpoint {
                peer_id: nas_2,
                hostname: "nas-2",
                addr: "192.0.2.6",
                port: 12002,
            },
            Some("fp-nas-2"),
            "ca",
        )
        .unwrap();
        assert_eq!(
            converge_peer_identity(&c, nas_2, "192.0.2.6").unwrap(),
            0,
            "distinct keys at the same address must never fuse"
        );
        let ids = active_ids(&c);
        assert!(
            ids.contains(node_2) && ids.contains(nas_2),
            "both distinct identities survive"
        );

        // Same address AND same key = genuinely the same host → DOES fold.
        let dup = "019e7105-aaaa-7bbb-8ccc-000000000001";
        upsert_peer(
            &c,
            PeerEndpoint {
                peer_id: dup,
                hostname: "node-2",
                addr: "192.0.2.6",
                port: 12002,
            },
            Some("fp-node-2"),
            "ca",
        )
        .unwrap();
        assert!(
            converge_peer_identity(&c, dup, "192.0.2.6").unwrap() >= 1,
            "same address + same key folds"
        );
    }

    #[test]
    fn dedup_same_identity_collapses_only_same_addr_and_fp() {
        let (_d, c) = test_conn();
        upsert_peer(
            &c,
            PeerEndpoint {
                peer_id: NODE_1,
                hostname: "node-1",
                addr: "192.0.2.15",
                port: 12002,
            },
            Some("fpF"),
            "ca",
        )
        .unwrap();
        upsert_peer(
            &c,
            PeerEndpoint {
                peer_id: NODE_1_DUP,
                hostname: "node-1",
                addr: "192.0.2.15",
                port: 12002,
            },
            Some("fpF"),
            "ca",
        )
        .unwrap();
        bump_last_seen(&c, NODE_1_DUP);
        // handshake path.
        upsert_peer(
            &c,
            PeerEndpoint {
                peer_id: NAS_1,
                hostname: "nas-1",
                addr: "192.0.2.11",
                port: 12002,
            },
            Some("fpA"),
            "ca",
        )
        .unwrap();
        upsert_peer(
            &c,
            PeerEndpoint {
                peer_id: NAS_1_DUP,
                hostname: "nas-1",
                addr: "192.0.2.11",
                port: 12002,
            },
            Some("fpB"),
            "ca",
        )
        .unwrap();

        let retired = dedup_same_identity_rows(&c).unwrap();
        assert_eq!(
            retired, 1,
            "only the same-addr same-fp node-1 pair collapses"
        );
        let ids = active_ids(&c);
        assert!(ids.contains(NODE_1_DUP), "node-1 canonical = freshest row");
        assert!(!ids.contains(NODE_1), "node-1 stale dup retired");
        assert!(
            ids.contains(NAS_1) && ids.contains(NAS_1_DUP),
            "nas-1 re-keyed rows left for handshake convergence"
        );
    }

    #[test]
    fn converge_folds_duplicate_row_onto_freshest_row() {
        let (_d, c) = test_conn();
        upsert_peer(
            &c,
            PeerEndpoint {
                peer_id: NODE_1,
                hostname: "node-1",
                addr: "192.0.2.15",
                port: 12002,
            },
            Some("fp"),
            "ca",
        )
        .unwrap();
        upsert_peer(
            &c,
            PeerEndpoint {
                peer_id: NODE_1_DUP,
                hostname: "node-1",
                addr: "192.0.2.15",
                port: 12002,
            },
            Some("fp"),
            "ca",
        )
        .unwrap();
        bump_last_seen(&c, NODE_1_DUP);

        let n = converge_peer_identity(&c, NODE_1, "192.0.2.15").unwrap();
        assert_eq!(n, 1);
        let ids = active_ids(&c);
        assert_eq!(ids.len(), 1);
        assert!(ids.contains(NODE_1_DUP), "freshest row is canonical");
    }

    fn bump_last_seen(c: &Connection, id: &str) {
        c.execute(
            "UPDATE mesh_peers SET last_seen_at = last_seen_at + 10 WHERE peer_id = ?1",
            params![id],
        )
        .unwrap();
    }

    #[test]
    fn converge_leaves_distinct_hosts_alone() {
        let (_d, c) = test_conn();
        upsert_peer(
            &c,
            PeerEndpoint {
                peer_id: HOSTX,
                hostname: "hostx",
                addr: "10.0.0.1",
                port: 12002,
            },
            Some("f1"),
            "ca",
        )
        .unwrap();
        upsert_peer(
            &c,
            PeerEndpoint {
                peer_id: HOSTY,
                hostname: "hosty",
                addr: "10.0.0.2",
                port: 12002,
            },
            Some("f2"),
            "ca",
        )
        .unwrap();
        // Different key AND different addr = different hosts: no merge.
        assert_eq!(converge_peer_identity(&c, HOSTX, "10.0.0.1").unwrap(), 0);
        assert_eq!(active_ids(&c).len(), 2);
    }

    #[test]
    fn pending_offer_roundtrip_and_lookup_by_code() {
        let (_d, c) = test_conn();
        let code = "4F2X9K";
        insert_pending_offer(
            &c,
            NewPendingOffer {
                offer_id: "off1",
                direction: "in",
                peer_pubkey_fp: "fpA",
                peer_hostname: "host-i",
                peer_addr: "10.0.0.1",
                peer_port: 12002,
                code_hash: &hash_code(code),
                mesh_ca_cert_pem: Some("CA-PEM"),
                inviter_peer_id: Some("host-i"),
                mesh_id: Some("mesh-1"),
                ttl_secs: 300,
                code_plain: None,
                candidate_addrs: &["10.0.0.1".to_owned(), "100.64.0.1".to_owned()],
            },
        )
        .unwrap();
        let found = find_pending_offer_by_code(&c, code).unwrap().unwrap();
        assert_eq!(found.offer_id, "off1");
        assert_eq!(found.peer_hostname, "host-i");
        // candidate_addrs round-trips through the CSV storage form.
        assert_eq!(found.candidate_addrs, vec!["10.0.0.1", "100.64.0.1"]);
        assert!(find_pending_offer_by_code(&c, "BAD").unwrap().is_none());
    }

    #[test]
    fn expired_offer_not_returned() {
        let (_d, c) = test_conn();
        insert_pending_offer(
            &c,
            NewPendingOffer {
                offer_id: "off2",
                direction: "in",
                peer_pubkey_fp: "fpA",
                peer_hostname: "host-i",
                peer_addr: "10.0.0.1",
                peer_port: 12002,
                code_hash: &hash_code("X"),
                mesh_ca_cert_pem: None,
                inviter_peer_id: None,
                mesh_id: None,
                ttl_secs: -1,
                code_plain: None,
                candidate_addrs: &[],
            },
        )
        .unwrap();
        assert!(find_pending_offer_by_code(&c, "X").unwrap().is_none());
    }

    #[test]
    fn peer_upsert_and_list() {
        let (_d, c) = test_conn();
        upsert_peer(
            &c,
            PeerEndpoint {
                peer_id: HOSTG,
                hostname: "host-g",
                addr: "192.0.2.5",
                port: 12002,
            },
            Some("fp1"),
            "ca-pem",
        )
        .unwrap();
        let peers = list_peers(&c).unwrap();
        assert_eq!(peers.len(), 1);
        assert_eq!(peers[0].peer_addr, "192.0.2.5");
        assert_eq!(peers[0].peer_port, 12002);
        assert_eq!(peers[0].pubkey_fp.as_deref(), Some("fp1"));
        assert!(peers[0].departed_at.is_none());
    }

    #[test]
    fn rejoining_clears_departed() {
        let (_d, c) = test_conn();
        upsert_peer(
            &c,
            PeerEndpoint {
                peer_id: HOSTG,
                hostname: "host-g",
                addr: "192.0.2.5",
                port: 12002,
            },
            None,
            "ca-pem",
        )
        .unwrap();
        mark_peer_departed(&c, HOSTG).unwrap();
        assert!(is_peer_departed(&c, HOSTG).unwrap());
        upsert_peer(
            &c,
            PeerEndpoint {
                peer_id: HOSTG,
                hostname: "host-g",
                addr: "192.0.2.5",
                port: 12002,
            },
            None,
            "ca-pem",
        )
        .unwrap();
        assert!(!is_peer_departed(&c, HOSTG).unwrap());
    }

    #[test]
    fn cleanup_unknown_stub_removes_matching_row() {
        let (_d, c) = test_conn();
        insert_legacy_unknown_stub(&c, "10.0.0.1");
        upsert_peer(
            &c,
            PeerEndpoint {
                peer_id: REAL,
                hostname: "host-i",
                addr: "10.0.0.1",
                port: 12002,
            },
            Some("fp"),
            "ca-pem",
        )
        .unwrap();
        cleanup_unknown_stub_at(&c, "10.0.0.1").unwrap();
        let ids = active_ids(&c);
        assert_eq!(ids.len(), 1);
        assert!(ids.contains(REAL));
    }

    #[test]
    fn cleanup_unknown_stub_at_different_addr_is_noop() {
        let (_d, c) = test_conn();
        insert_legacy_unknown_stub(&c, "10.0.0.1");
        // Caller passes the addr of a NEW peer we just paired with — if that
        // addr doesn't match the stub, the stub stays (other host's leftover).
        cleanup_unknown_stub_at(&c, "10.0.0.2").unwrap();
        let peers = list_peers(&c).unwrap();
        assert_eq!(peers.len(), 1);
        assert_eq!(peers[0].peer_id, "unknown");
    }

    #[test]
    fn cleanup_unknown_stub_when_no_stub_present_is_noop() {
        let (_d, c) = test_conn();
        upsert_peer(
            &c,
            PeerEndpoint {
                peer_id: REAL,
                hostname: "host-i",
                addr: "10.0.0.1",
                port: 12002,
            },
            Some("fp"),
            "ca-pem",
        )
        .unwrap();
        cleanup_unknown_stub_at(&c, "10.0.0.1").unwrap();
        let peers = list_peers(&c).unwrap();
        assert_eq!(peers.len(), 1);
        assert_eq!(peers[0].peer_id, REAL);
    }

    fn n(i: u32) -> String {
        format!("019f0000-0000-7000-8000-{i:012}")
    }

    fn held(c: &Connection, scope: &str) -> i64 {
        nonce_count(c, scope).unwrap()
    }

    #[test]
    fn a_mesh_nonce_is_single_use_across_reopen() {
        let (d, c) = test_conn();
        assert!(
            record_mesh_nonce(
                &c,
                MeshNonce {
                    method: "m",
                    sender: "s",
                    nonce: &n(1),
                    expires_at: 160
                },
                100
            )
            .unwrap()
        );
        assert!(
            !record_mesh_nonce(
                &c,
                MeshNonce {
                    method: "m",
                    sender: "s",
                    nonce: &n(1),
                    expires_at: 160
                },
                100
            )
            .unwrap()
        );
        drop(c);
        let c = crate::open_unencrypted(&d.path().join("orca.db")).unwrap();
        assert!(
            !record_mesh_nonce(
                &c,
                MeshNonce {
                    method: "m",
                    sender: "s",
                    nonce: &n(1),
                    expires_at: 160
                },
                110
            )
            .unwrap()
        );
    }

    #[test]
    fn a_non_uuid_mesh_nonce_is_refused() {
        let (_d, c) = test_conn();
        let err = record_mesh_nonce(
            &c,
            MeshNonce {
                method: "m",
                sender: "s",
                nonce: "not-a-uuid",
                expires_at: 160,
            },
            100,
        )
        .unwrap_err();
        assert!(err.to_string().contains("UUID"), "{err}");
    }

    #[test]
    fn mesh_nonces_are_pruned_only_after_a_skew_margin() {
        let (_d, c) = test_conn();
        assert!(
            record_mesh_nonce(
                &c,
                MeshNonce {
                    method: "m",
                    sender: "s",
                    nonce: &n(1),
                    expires_at: 150
                },
                100
            )
            .unwrap()
        );
        assert!(
            !record_mesh_nonce(
                &c,
                MeshNonce {
                    method: "m",
                    sender: "s",
                    nonce: &n(1),
                    expires_at: 150
                },
                151
            )
            .unwrap()
        );
        assert!(
            record_mesh_nonce(
                &c,
                MeshNonce {
                    method: "m",
                    sender: "s",
                    nonce: &n(2),
                    expires_at: 600
                },
                150 + MESH_NONCE_PRUNE_MARGIN_SECS
            )
            .unwrap()
        );
        assert_eq!(held(&c, "all"), 1);
        assert_eq!(held(&c, "sender:s"), 1);
    }

    #[test]
    fn a_mesh_nonce_outside_the_window_is_refused() {
        let (_d, c) = test_conn();
        let stale = 100 - MESH_NONCE_PRUNE_MARGIN_SECS;
        assert!(
            record_mesh_nonce(
                &c,
                MeshNonce {
                    method: "m",
                    sender: "s",
                    nonce: &n(1),
                    expires_at: stale
                },
                100
            )
            .is_err()
        );
        assert!(
            record_mesh_nonce(
                &c,
                MeshNonce {
                    method: "m",
                    sender: "s",
                    nonce: &n(2),
                    expires_at: 100 + MESH_NONCE_HORIZON_SECS + 1
                },
                100
            )
            .is_err()
        );
    }

    fn fill(c: &Connection, scope: &str, count: i64) {
        c.execute(
            "INSERT INTO mesh_nonce_counts (scope, n) VALUES (?1, ?2)
             ON CONFLICT(scope) DO UPDATE SET n = excluded.n",
            params![scope, count],
        )
        .unwrap();
    }

    #[test]
    fn one_sender_cannot_fill_the_nonce_store() {
        let (_d, c) = test_conn();
        fill(&c, "sender:noisy", MESH_NONCE_SENDER_CAP);
        let err = record_mesh_nonce(
            &c,
            MeshNonce {
                method: "m",
                sender: "noisy",
                nonce: &n(1),
                expires_at: 160,
            },
            100,
        )
        .unwrap_err();
        assert!(err.to_string().contains("sender noisy"), "{err}");
        assert!(
            record_mesh_nonce(
                &c,
                MeshNonce {
                    method: "m",
                    sender: "quiet",
                    nonce: &n(2),
                    expires_at: 160
                },
                100
            )
            .unwrap()
        );
    }

    #[test]
    fn exec_nonces_leave_headroom_for_credential_methods() {
        let (_d, c) = test_conn();
        fill(&c, "exec", MESH_NONCE_EXEC_CAP);
        let err = record_mesh_nonce(
            &c,
            MeshNonce {
                method: MESH_EXEC_NONCE_METHOD,
                sender: "s",
                nonce: &n(1),
                expires_at: 160,
            },
            100,
        )
        .unwrap_err();
        assert!(err.to_string().contains("mesh/exec"), "{err}");
        assert!(
            record_mesh_nonce(
                &c,
                MeshNonce {
                    method: "mesh/push-ca-state",
                    sender: "s",
                    nonce: &n(2),
                    expires_at: 160
                },
                100
            )
            .unwrap()
        );
    }

    #[test]
    fn a_full_mesh_nonce_store_refuses_new_nonces() {
        let (_d, c) = test_conn();
        fill(&c, "all", MESH_NONCE_CAP);
        let err = record_mesh_nonce(
            &c,
            MeshNonce {
                method: "m",
                sender: "s",
                nonce: &n(1),
                expires_at: 160,
            },
            100,
        )
        .unwrap_err();
        assert!(err.to_string().contains("full"), "{err}");
    }

    #[test]
    fn nonce_counters_track_inserts_and_prunes() {
        let (_d, c) = test_conn();
        for i in 0..3 {
            record_mesh_nonce(
                &c,
                MeshNonce {
                    method: MESH_EXEC_NONCE_METHOD,
                    sender: "s",
                    nonce: &n(i),
                    expires_at: 150,
                },
                100,
            )
            .unwrap();
        }
        assert_eq!(
            (held(&c, "all"), held(&c, "exec"), held(&c, "sender:s")),
            (3, 3, 3)
        );
        record_mesh_nonce(
            &c,
            MeshNonce {
                method: "m",
                sender: "t",
                nonce: &n(9),
                expires_at: 1_000,
            },
            900,
        )
        .unwrap();
        assert_eq!(
            (held(&c, "all"), held(&c, "exec"), held(&c, "sender:s")),
            (1, 0, 0)
        );
    }

    #[test]
    fn a_promotion_grant_is_recorded_against_its_issuer() {
        let (_d, c) = test_conn();
        consume_promotion_grant(
            &c,
            NewPromotionGrant {
                issuer: "issuer",
                nonce: &n(1),
                issued_at: 100,
                expires_at: 700,
            },
            110,
        )
        .unwrap();
        assert!(consumed_promotion_from(&c, "issuer", &n(1)).unwrap());
        assert!(!consumed_promotion_from(&c, "other", &n(1)).unwrap());
        let err = consume_promotion_grant(
            &c,
            NewPromotionGrant {
                issuer: "issuer",
                nonce: &n(1),
                issued_at: 100,
                expires_at: 700,
            },
            120,
        )
        .unwrap_err();
        let oe = err
            .downcast_ref::<contract::OrcaError>()
            .expect("typed refusal");
        assert_eq!(oe.kind, contract::ErrorKind::Forbidden);
        assert!(!format!("{err:#}").contains("grant"), "{err:#}");
    }

    #[test]
    fn secure_and_mesh_id() {
        let (_d, c) = test_conn();
        assert!(!crate::mesh::get_secure(&c).unwrap());
        set_secure(&c, true).unwrap();
        assert!(crate::mesh::get_secure(&c).unwrap());
        assert!(get_mesh_id(&c).unwrap().is_none());
        set_mesh_id(&c, "mesh-xyz").unwrap();
        assert_eq!(get_mesh_id(&c).unwrap().as_deref(), Some("mesh-xyz"));
    }

    #[test]
    fn wipe_clears_state() {
        let (_d, c) = test_conn();
        upsert_peer(
            &c,
            PeerEndpoint {
                peer_id: HOSTG,
                hostname: "host-g",
                addr: "192.0.2.5",
                port: 12002,
            },
            None,
            "ca-pem",
        )
        .unwrap();
        upsert_discovery(
            &c,
            DiscoveredPeer {
                pubkey_fp: "fp1",
                peer_id: None,
                hostname: "host-g",
                addr: "192.0.2.5",
                port: 12002,
                state: "unclaimed",
                can_invite: false,
            },
        )
        .unwrap();
        set_secure(&c, true).unwrap();
        wipe_mesh_membership(&c).unwrap();
        assert!(list_peers(&c).unwrap().is_empty());
        assert!(list_discovery(&c).unwrap().is_empty());
        assert!(!crate::mesh::get_secure(&c).unwrap());
    }

    // ── hash_code / addr_route_kind / csv helpers ────────────────────────────

    #[test]
    fn hash_code_is_stable_sha256_hex() {
        // Deterministic, lowercase, 64 hex chars; distinct inputs differ.
        let h = hash_code("4F2X9K");
        assert_eq!(h.len(), 64);
        assert!(
            h.chars()
                .all(|ch| ch.is_ascii_hexdigit() && !ch.is_ascii_uppercase())
        );
        assert_eq!(h, hash_code("4F2X9K"), "same input → same hash");
        assert_ne!(h, hash_code("4F2X9L"), "different input → different hash");
    }

    #[test]
    fn addr_route_kind_classifies_v4_v6_and_fqdn() {
        assert_eq!(addr_route_kind("192.0.2.5"), "lan_v4");
        assert_eq!(addr_route_kind("host.local"), "lan_v4");
        assert_eq!(addr_route_kind("fe80::1"), "lan_v6");
        assert_eq!(addr_route_kind("2001:db8::dead:beef"), "lan_v6");
    }

    #[test]
    fn split_addrs_trims_and_drops_empties() {
        assert_eq!(split_addrs(""), Vec::<String>::new());
        assert_eq!(split_addrs("  , ,"), Vec::<String>::new());
        assert_eq!(
            split_addrs(" 10.0.0.1 , ,100.64.0.1 "),
            vec!["10.0.0.1", "100.64.0.1"]
        );
    }

    #[test]
    fn join_split_addrs_roundtrip() {
        let addrs = vec!["10.0.0.1".to_owned(), "fe80::1".to_owned()];
        assert_eq!(join_addrs(&addrs), "10.0.0.1,fe80::1");
        assert_eq!(split_addrs(&join_addrs(&addrs)), addrs);
        assert_eq!(join_addrs(&[]), "");
    }

    // ── serde shapes (assert on serialized strings, never Value) ──────────────

    #[test]
    fn discovery_row_serialize_shape() {
        let (_d, c) = test_conn();
        upsert_discovery(
            &c,
            DiscoveredPeer {
                pubkey_fp: "fpZ",
                peer_id: Some("pid1"),
                hostname: "host-g",
                addr: "192.0.2.5",
                port: 12002,
                state: "unclaimed",
                can_invite: true,
            },
        )
        .unwrap();
        let row = &list_discovery(&c).unwrap()[0];
        let json = serde_json::to_string(row).unwrap();
        assert!(json.contains("\"pubkey_fp\":\"fpZ\""), "{json}");
        assert!(json.contains("\"peer_id\":\"pid1\""), "{json}");
        assert!(json.contains("\"port\":12002"), "{json}");
        assert!(json.contains("\"can_invite\":true"), "{json}");
    }

    #[test]
    fn pending_offer_serialize_shape() {
        let (_d, c) = test_conn();
        insert_pending_offer(
            &c,
            NewPendingOffer {
                offer_id: "off-s",
                direction: "in",
                peer_pubkey_fp: "fpA",
                peer_hostname: "host-i",
                peer_addr: "10.0.0.1",
                peer_port: 12002,
                code_hash: &hash_code("ZZ"),
                mesh_ca_cert_pem: None,
                inviter_peer_id: None,
                mesh_id: None,
                ttl_secs: 300,
                code_plain: Some("ZZ"),
                candidate_addrs: &["10.0.0.1".to_owned()],
            },
        )
        .unwrap();
        let row = &list_pending_offers(&c, "in").unwrap()[0];
        let json = serde_json::to_string(row).unwrap();
        assert!(json.contains("\"offer_id\":\"off-s\""), "{json}");
        assert!(json.contains("\"direction\":\"in\""), "{json}");
        assert!(json.contains("\"code_plain\":\"ZZ\""), "{json}");
        assert!(
            json.contains("\"candidate_addrs\":[\"10.0.0.1\"]"),
            "{json}"
        );
    }

    #[test]
    fn peer_row_serialize_shape() {
        let (_d, c) = test_conn();
        upsert_peer(
            &c,
            PeerEndpoint {
                peer_id: HOSTG,
                hostname: "host-g",
                addr: "192.0.2.5",
                port: 12002,
            },
            Some("fp1"),
            "ca",
        )
        .unwrap();
        let peer_json = serde_json::to_string(&list_peers(&c).unwrap()[0]).unwrap();
        assert!(
            peer_json.contains("\"peer_addr\":\"192.0.2.5\""),
            "{peer_json}"
        );
        assert!(!peer_json.contains("secure"), "{peer_json}");
    }

    // ── discovery: evict_stale_self / list_unclaimed_discovery ────────────────

    #[test]
    fn evict_stale_self_drops_other_fp_same_hostname() {
        let (_d, c) = test_conn();
        // A stale self identity (old key) plus an unrelated host's row.
        upsert_discovery(
            &c,
            DiscoveredPeer {
                pubkey_fp: "old-fp",
                peer_id: None,
                hostname: "me",
                addr: "192.0.2.5",
                port: 12002,
                state: "unclaimed",
                can_invite: false,
            },
        )
        .unwrap();
        upsert_discovery(
            &c,
            DiscoveredPeer {
                pubkey_fp: "keep-fp",
                peer_id: None,
                hostname: "other",
                addr: "10.0.0.7",
                port: 12002,
                state: "unclaimed",
                can_invite: false,
            },
        )
        .unwrap();
        // Our current identity is "new-fp": evict any "me" row not matching it.
        evict_stale_self(&c, "me", "new-fp").unwrap();
        let ids: Vec<String> = list_discovery(&c)
            .unwrap()
            .into_iter()
            .map(|r| r.pubkey_fp)
            .collect();
        assert!(!ids.iter().any(|f| f == "old-fp"), "stale self row evicted");
        assert!(ids.iter().any(|f| f == "keep-fp"), "other host untouched");
        // A row that DOES match the current fp survives.
        upsert_discovery(
            &c,
            DiscoveredPeer {
                pubkey_fp: "new-fp",
                peer_id: None,
                hostname: "me",
                addr: "192.0.2.5",
                port: 12002,
                state: "unclaimed",
                can_invite: false,
            },
        )
        .unwrap();
        evict_stale_self(&c, "me", "new-fp").unwrap();
        assert!(
            list_discovery(&c)
                .unwrap()
                .iter()
                .any(|r| r.pubkey_fp == "new-fp"),
            "matching self row kept"
        );
    }

    #[test]
    fn list_unclaimed_discovery_filters_by_state() {
        let (_d, c) = test_conn();
        upsert_discovery(
            &c,
            DiscoveredPeer {
                pubkey_fp: "fp-u",
                peer_id: None,
                hostname: "a",
                addr: "10.0.0.1",
                port: 12002,
                state: "unclaimed",
                can_invite: false,
            },
        )
        .unwrap();
        upsert_discovery(
            &c,
            DiscoveredPeer {
                pubkey_fp: "fp-c",
                peer_id: None,
                hostname: "b",
                addr: "10.0.0.2",
                port: 12002,
                state: "mesh:abc",
                can_invite: true,
            },
        )
        .unwrap();
        let unclaimed = list_unclaimed_discovery(&c).unwrap();
        assert_eq!(unclaimed.len(), 1);
        assert_eq!(unclaimed[0].pubkey_fp, "fp-u");
    }

    // ── pending offers: outbound / any-expiry / delete / has-open ─────────────

    #[test]
    fn find_any_expiry_returns_expired_offer() {
        let (_d, c) = test_conn();
        insert_pending_offer(
            &c,
            NewPendingOffer {
                offer_id: "off-e",
                direction: "in",
                peer_pubkey_fp: "fpA",
                peer_hostname: "host-i",
                peer_addr: "10.0.0.1",
                peer_port: 12002,
                code_hash: &hash_code("EXP"),
                mesh_ca_cert_pem: None,
                inviter_peer_id: None,
                mesh_id: None,
                ttl_secs: -100,
                code_plain: None,
                candidate_addrs: &[],
            },
        )
        .unwrap();
        // Non-expiry variant hides it; any-expiry surfaces it (wrong-code vs
        // expired distinction the CLI relies on).
        assert!(find_pending_offer_by_code(&c, "EXP").unwrap().is_none());
        let found = find_pending_offer_by_code_any_expiry(&c, "EXP")
            .unwrap()
            .unwrap();
        assert_eq!(found.offer_id, "off-e");
        // A code that matches nothing is None even any-expiry.
        assert!(
            find_pending_offer_by_code_any_expiry(&c, "NOPE")
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn outbound_offer_lookup_requires_code_and_fp() {
        let (_d, c) = test_conn();
        insert_pending_offer(
            &c,
            NewPendingOffer {
                offer_id: "off-o",
                direction: "out",
                peer_pubkey_fp: "fp-target",
                peer_hostname: "peerh",
                peer_addr: "10.0.0.9",
                peer_port: 12002,
                code_hash: &hash_code("OUT"),
                mesh_ca_cert_pem: None,
                inviter_peer_id: None,
                mesh_id: None,
                ttl_secs: 300,
                code_plain: None,
                candidate_addrs: &[],
            },
        )
        .unwrap();
        // Correct code + fp matches.
        assert_eq!(
            find_outbound_offer_by_code_and_fp(&c, "OUT", "fp-target")
                .unwrap()
                .unwrap()
                .offer_id,
            "off-o"
        );
        // Wrong fp → no match even with right code.
        assert!(
            find_outbound_offer_by_code_and_fp(&c, "OUT", "fp-other")
                .unwrap()
                .is_none()
        );
        // Inbound-only lookups never see the 'out' row.
        assert!(find_pending_offer_by_code(&c, "OUT").unwrap().is_none());
    }

    #[test]
    fn join_token_is_single_use() {
        let (_d, c) = test_conn();
        insert_join_token(&c, "tok-1", 300).unwrap();
        assert!(consume_join_token(&c, "tok-1").unwrap());
        assert!(!consume_join_token(&c, "tok-1").unwrap());
    }

    #[test]
    fn join_token_expired_is_refused() {
        let (_d, c) = test_conn();
        insert_join_token(&c, "tok-old", -1).unwrap();
        assert!(!consume_join_token(&c, "tok-old").unwrap());
    }

    #[test]
    fn join_token_forged_is_refused() {
        let (_d, c) = test_conn();
        insert_join_token(&c, "tok-real", 300).unwrap();
        assert!(!consume_join_token(&c, "tok-forged").unwrap());
        assert!(consume_join_token(&c, "tok-real").unwrap());
    }

    #[test]
    fn has_open_outbound_offer_tracks_expiry() {
        let (_d, c) = test_conn();
        assert!(!has_open_outbound_offer(&c, "fp-x").unwrap());
        insert_pending_offer(
            &c,
            NewPendingOffer {
                offer_id: "off-live",
                direction: "out",
                peer_pubkey_fp: "fp-x",
                peer_hostname: "peerh",
                peer_addr: "10.0.0.9",
                peer_port: 12002,
                code_hash: &hash_code("A"),
                mesh_ca_cert_pem: None,
                inviter_peer_id: None,
                mesh_id: None,
                ttl_secs: 300,
                code_plain: None,
                candidate_addrs: &[],
            },
        )
        .unwrap();
        assert!(has_open_outbound_offer(&c, "fp-x").unwrap());
        // An expired outbound offer does not count as open.
        insert_pending_offer(
            &c,
            NewPendingOffer {
                offer_id: "off-dead",
                direction: "out",
                peer_pubkey_fp: "fp-y",
                peer_hostname: "peerh",
                peer_addr: "10.0.0.10",
                peer_port: 12002,
                code_hash: &hash_code("B"),
                mesh_ca_cert_pem: None,
                inviter_peer_id: None,
                mesh_id: None,
                ttl_secs: -1,
                code_plain: None,
                candidate_addrs: &[],
            },
        )
        .unwrap();
        assert!(!has_open_outbound_offer(&c, "fp-y").unwrap());
    }

    #[test]
    fn delete_pending_offer_removes_row() {
        let (_d, c) = test_conn();
        insert_pending_offer(
            &c,
            NewPendingOffer {
                offer_id: "off-d",
                direction: "in",
                peer_pubkey_fp: "fpA",
                peer_hostname: "host-i",
                peer_addr: "10.0.0.1",
                peer_port: 12002,
                code_hash: &hash_code("D"),
                mesh_ca_cert_pem: None,
                inviter_peer_id: None,
                mesh_id: None,
                ttl_secs: 300,
                code_plain: None,
                candidate_addrs: &[],
            },
        )
        .unwrap();
        assert_eq!(list_pending_offers(&c, "in").unwrap().len(), 1);
        delete_pending_offer(&c, "off-d").unwrap();
        assert!(list_pending_offers(&c, "in").unwrap().is_empty());
        // Deleting a non-existent id is a silent no-op.
        delete_pending_offer(&c, "ghost").unwrap();
    }

    #[test]
    fn delete_outbound_offers_by_addr_counts_removed() {
        let (_d, c) = test_conn();
        insert_pending_offer(
            &c,
            NewPendingOffer {
                offer_id: "o1",
                direction: "out",
                peer_pubkey_fp: "fp1",
                peer_hostname: "h1",
                peer_addr: "10.0.0.1",
                peer_port: 12002,
                code_hash: &hash_code("1"),
                mesh_ca_cert_pem: None,
                inviter_peer_id: None,
                mesh_id: None,
                ttl_secs: 300,
                code_plain: None,
                candidate_addrs: &[],
            },
        )
        .unwrap();
        insert_pending_offer(
            &c,
            NewPendingOffer {
                offer_id: "o2",
                direction: "out",
                peer_pubkey_fp: "fp2",
                peer_hostname: "h1",
                peer_addr: "10.0.0.1",
                peer_port: 12002,
                code_hash: &hash_code("2"),
                mesh_ca_cert_pem: None,
                inviter_peer_id: None,
                mesh_id: None,
                ttl_secs: -5,
                code_plain: None,
                candidate_addrs: &[],
            },
        )
        .unwrap();
        insert_pending_offer(
            &c,
            NewPendingOffer {
                offer_id: "o3",
                direction: "out",
                peer_pubkey_fp: "fp3",
                peer_hostname: "h2",
                peer_addr: "10.0.0.2",
                peer_port: 12002,
                code_hash: &hash_code("3"),
                mesh_ca_cert_pem: None,
                inviter_peer_id: None,
                mesh_id: None,
                ttl_secs: 300,
                code_plain: None,
                candidate_addrs: &[],
            },
        )
        .unwrap();
        // Both offers at the addr (incl. the expired one) are removed.
        assert_eq!(delete_outbound_offers_by_addr(&c, "10.0.0.1").unwrap(), 2);
        // The other addr is untouched; a second call removes nothing.
        assert_eq!(delete_outbound_offers_by_addr(&c, "10.0.0.1").unwrap(), 0);
        assert_eq!(list_pending_offers(&c, "out").unwrap().len(), 1);
    }

    #[test]
    fn delete_outbound_offers_by_fp_spares_other_fps_at_the_same_addr() {
        let (_d, c) = test_conn();
        for (id, fp) in [("o1", "fp1"), ("o2", "fp2")] {
            insert_pending_offer(
                &c,
                NewPendingOffer {
                    offer_id: id,
                    direction: "out",
                    peer_pubkey_fp: fp,
                    peer_hostname: "h1",
                    peer_addr: "10.0.0.1",
                    peer_port: 12002,
                    code_hash: &hash_code(id),
                    mesh_ca_cert_pem: None,
                    inviter_peer_id: None,
                    mesh_id: None,
                    ttl_secs: 300,
                    code_plain: None,
                    candidate_addrs: &[],
                },
            )
            .unwrap();
        }
        assert_eq!(delete_outbound_offers_by_fp(&c, "fp1").unwrap(), 1);
        assert_eq!(delete_outbound_offers_by_fp(&c, "fp1").unwrap(), 0);
        let left = list_pending_offers(&c, "out").unwrap();
        assert_eq!(left.len(), 1);
        assert_eq!(left[0].peer_pubkey_fp, "fp2");
    }

    #[test]
    fn list_pending_offers_orders_and_filters_by_direction() {
        let (_d, c) = test_conn();
        insert_pending_offer(
            &c,
            NewPendingOffer {
                offer_id: "in1",
                direction: "in",
                peer_pubkey_fp: "fpA",
                peer_hostname: "h",
                peer_addr: "10.0.0.1",
                peer_port: 12002,
                code_hash: &hash_code("i1"),
                mesh_ca_cert_pem: None,
                inviter_peer_id: None,
                mesh_id: None,
                ttl_secs: 300,
                code_plain: None,
                candidate_addrs: &[],
            },
        )
        .unwrap();
        insert_pending_offer(
            &c,
            NewPendingOffer {
                offer_id: "out1",
                direction: "out",
                peer_pubkey_fp: "fpB",
                peer_hostname: "h",
                peer_addr: "10.0.0.2",
                peer_port: 12002,
                code_hash: &hash_code("o1"),
                mesh_ca_cert_pem: None,
                inviter_peer_id: None,
                mesh_id: None,
                ttl_secs: 300,
                code_plain: None,
                candidate_addrs: &[],
            },
        )
        .unwrap();
        let ins = list_pending_offers(&c, "in").unwrap();
        assert_eq!(ins.len(), 1);
        assert_eq!(ins[0].offer_id, "in1");
        assert_eq!(list_pending_offers(&c, "out").unwrap()[0].offer_id, "out1");
    }

    // ── upsert_peer uuidv7 guard ──────────────────────────────────────────────

    #[test]
    fn upsert_peer_rejects_non_uuidv7() {
        let (_d, c) = test_conn();
        for bad in ["peer.abc", "unknown", "not-a-uuid", ""] {
            let err = upsert_peer(
                &c,
                PeerEndpoint {
                    peer_id: bad,
                    hostname: "h",
                    addr: "10.0.0.1",
                    port: 12002,
                },
                Some("fp"),
                "ca",
            )
            .unwrap_err();
            assert!(
                err.to_string().contains("uuidv7"),
                "expected refusal for {bad:?}: {err}"
            );
        }
        assert!(active_ids(&c).is_empty());
    }

    #[test]
    fn upsert_peer_empty_addr_seeds_no_route() {
        let (_d, c) = test_conn();
        upsert_peer(
            &c,
            PeerEndpoint {
                peer_id: HOSTG,
                hostname: "host-g",
                addr: "",
                port: 12002,
            },
            Some("fp"),
            "ca",
        )
        .unwrap();
        // No route seeded → derived peer_addr is empty.
        assert_eq!(list_peers(&c).unwrap()[0].peer_addr, "");
    }

    #[test]
    fn upsert_peer_preserves_pubkey_fp_on_null_update() {
        let (_d, c) = test_conn();
        upsert_peer(
            &c,
            PeerEndpoint {
                peer_id: HOSTG,
                hostname: "host-g",
                addr: "192.0.2.5",
                port: 12002,
            },
            Some("fp1"),
            "ca",
        )
        .unwrap();
        // A later upsert with None fp must COALESCE-preserve the pinned key.
        upsert_peer(
            &c,
            PeerEndpoint {
                peer_id: HOSTG,
                hostname: "host-g",
                addr: "192.0.2.5",
                port: 12002,
            },
            None,
            "ca",
        )
        .unwrap();
        assert_eq!(pinned_pubkey_fp(&c, HOSTG).unwrap().as_deref(), Some("fp1"));
    }

    // ── pinned_pubkey_fp / peer_exists / peer_pubkey_fp_raw ───────────────────

    #[test]
    fn pinned_pubkey_fp_none_for_unknown_departed_or_unpinned() {
        let (_d, c) = test_conn();
        assert!(
            pinned_pubkey_fp(&c, HOSTG).unwrap().is_none(),
            "unknown peer"
        );
        upsert_peer(
            &c,
            PeerEndpoint {
                peer_id: HOSTG,
                hostname: "h",
                addr: "192.0.2.5",
                port: 12002,
            },
            None,
            "ca",
        )
        .unwrap();
        assert!(
            pinned_pubkey_fp(&c, HOSTG).unwrap().is_none(),
            "no pinned fp"
        );
        upsert_peer(
            &c,
            PeerEndpoint {
                peer_id: HOSTG,
                hostname: "h",
                addr: "192.0.2.5",
                port: 12002,
            },
            Some("fp1"),
            "ca",
        )
        .unwrap();
        assert_eq!(pinned_pubkey_fp(&c, HOSTG).unwrap().as_deref(), Some("fp1"));
        mark_peer_departed(&c, HOSTG).unwrap();
        assert!(
            pinned_pubkey_fp(&c, HOSTG).unwrap().is_none(),
            "departed peer refused"
        );
    }

    #[test]
    fn pin_peer_identity_sticks() {
        let (_d, conn) = test_conn();
        let id = utils::id::new();
        upsert_peer(
            &conn,
            PeerEndpoint {
                peer_id: &id,
                hostname: "h",
                addr: "10.0.0.2",
                port: 12002,
            },
            None,
            "",
        )
        .unwrap();
        assert!(!is_peer_identity_pinned(&conn, &id).unwrap());
        pin_peer_identity(&conn, &id).unwrap();
        assert!(is_peer_identity_pinned(&conn, &id).unwrap());
        upsert_peer(
            &conn,
            PeerEndpoint {
                peer_id: &id,
                hostname: "h",
                addr: "10.0.0.2",
                port: 12002,
            },
            None,
            "",
        )
        .unwrap();
        assert!(is_peer_identity_pinned(&conn, &id).unwrap());
    }

    #[test]
    fn unpin_peer_identity_clears_only_a_set_pin() {
        let (_d, conn) = test_conn();
        let id = utils::id::new();
        upsert_peer(
            &conn,
            PeerEndpoint {
                peer_id: &id,
                hostname: "h",
                addr: "10.0.0.2",
                port: 12002,
            },
            None,
            "",
        )
        .unwrap();
        assert!(!unpin_peer_identity(&conn, &id).unwrap());
        pin_peer_identity(&conn, &id).unwrap();
        assert!(unpin_peer_identity(&conn, &id).unwrap());
        assert!(!is_peer_identity_pinned(&conn, &id).unwrap());
    }

    #[test]
    fn peer_exists_reflects_row_presence() {
        let (_d, c) = test_conn();
        assert!(!peer_exists(&c, HOSTG).unwrap());
        upsert_peer(
            &c,
            PeerEndpoint {
                peer_id: HOSTG,
                hostname: "h",
                addr: "192.0.2.5",
                port: 12002,
            },
            None,
            "ca",
        )
        .unwrap();
        assert!(peer_exists(&c, HOSTG).unwrap());
    }

    #[test]
    fn peer_pubkey_fp_raw_three_way_signal() {
        let (_d, c) = test_conn();
        // No row → None.
        assert!(peer_pubkey_fp_raw(&c, HOSTG).unwrap().is_none());
        // Row without pinned fp → Some(None).
        upsert_peer(
            &c,
            PeerEndpoint {
                peer_id: HOSTG,
                hostname: "h",
                addr: "192.0.2.5",
                port: 12002,
            },
            None,
            "ca",
        )
        .unwrap();
        assert_eq!(peer_pubkey_fp_raw(&c, HOSTG).unwrap(), Some(None));
        // Row with pinned fp → Some(Some(fp)).
        upsert_peer(
            &c,
            PeerEndpoint {
                peer_id: HOSTG,
                hostname: "h",
                addr: "192.0.2.5",
                port: 12002,
            },
            Some("fpX"),
            "ca",
        )
        .unwrap();
        assert_eq!(
            peer_pubkey_fp_raw(&c, HOSTG).unwrap(),
            Some(Some("fpX".to_owned()))
        );
    }

    // ── unmark_peer_departed ──────────────────────────────────────────────────

    #[test]
    fn unmark_peer_departed_only_when_departed() {
        let (_d, c) = test_conn();
        upsert_peer(
            &c,
            PeerEndpoint {
                peer_id: HOSTG,
                hostname: "h",
                addr: "192.0.2.5",
                port: 12002,
            },
            None,
            "ca",
        )
        .unwrap();
        // Not departed → returns false, no change.
        assert!(!unmark_peer_departed(&c, HOSTG).unwrap());
        mark_peer_departed(&c, HOSTG).unwrap();
        assert!(is_peer_departed(&c, HOSTG).unwrap());
        // Departed → clears flag, returns true.
        assert!(unmark_peer_departed(&c, HOSTG).unwrap());
        assert!(!is_peer_departed(&c, HOSTG).unwrap());
        // Already cleared → false again.
        assert!(!unmark_peer_departed(&c, HOSTG).unwrap());
    }

    // ── forget_peer full sweep ────────────────────────────────────────────────

    #[test]
    fn forget_peer_purges_all_tables_and_counts() {
        let (_d, c) = test_conn();
        upsert_peer(
            &c,
            PeerEndpoint {
                peer_id: NAS_1,
                hostname: "nas-1",
                addr: "192.0.2.5",
                port: 12002,
            },
            Some("fp"),
            "ca",
        )
        .unwrap();
        upsert_discovery(
            &c,
            DiscoveredPeer {
                pubkey_fp: "fp",
                peer_id: Some(NAS_1),
                hostname: "nas-1",
                addr: "192.0.2.5",
                port: 12002,
                state: "unclaimed",
                can_invite: false,
            },
        )
        .unwrap();
        insert_pending_offer(
            &c,
            NewPendingOffer {
                offer_id: "o",
                direction: "out",
                peer_pubkey_fp: "fp",
                peer_hostname: "nas-1",
                peer_addr: "192.0.2.5",
                peer_port: 12002,
                code_hash: &hash_code("c"),
                mesh_ca_cert_pem: None,
                inviter_peer_id: Some(NAS_1),
                mesh_id: None,
                ttl_secs: 300,
                code_plain: None,
                candidate_addrs: &[],
            },
        )
        .unwrap();
        let removed = forget_peer(&c, NAS_1).unwrap();
        assert_eq!(removed, 3);
        assert!(!peer_exists(&c, NAS_1).unwrap());
        assert!(is_peer_forgotten(&c, NAS_1).unwrap());
    }

    // ── mesh_self: ca_previous_expires_at ─────────────────────────────────────

    #[test]
    fn ca_previous_expires_at_roundtrip() {
        let (_d, c) = test_conn();
        assert!(get_ca_previous_expires_at(&c).unwrap().is_none());
        set_ca_previous_expires_at(&c, Some(1_234_567)).unwrap();
        assert_eq!(get_ca_previous_expires_at(&c).unwrap(), Some(1_234_567));
        // Setting None clears it back out.
        set_ca_previous_expires_at(&c, None).unwrap();
        assert!(get_ca_previous_expires_at(&c).unwrap().is_none());
    }

    // ── reconcile edge branches ───────────────────────────────────────────────

    #[test]
    fn converge_noop_for_single_row() {
        let (_d, c) = test_conn();
        upsert_peer(
            &c,
            PeerEndpoint {
                peer_id: HOSTG,
                hostname: "h",
                addr: "192.0.2.5",
                port: 12002,
            },
            Some("fp"),
            "ca",
        )
        .unwrap();
        assert_eq!(converge_peer_identity(&c, HOSTG, "192.0.2.5").unwrap(), 0);
    }

    #[test]
    fn dedup_ignores_peers_without_routes() {
        let (_d, c) = test_conn();
        // Rows with no seeded route are excluded from the grouping entirely.
        upsert_peer(
            &c,
            PeerEndpoint {
                peer_id: HOSTX,
                hostname: "h",
                addr: "",
                port: 12002,
            },
            Some("fp"),
            "ca",
        )
        .unwrap();
        upsert_peer(
            &c,
            PeerEndpoint {
                peer_id: HOSTY,
                hostname: "h",
                addr: "",
                port: 12002,
            },
            Some("fp"),
            "ca",
        )
        .unwrap();
        assert_eq!(dedup_same_identity_rows(&c).unwrap(), 0);
        assert_eq!(active_ids(&c).len(), 2);
    }
}
