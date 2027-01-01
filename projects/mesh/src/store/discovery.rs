use anyhow::Result;
use db::table::{SqlValue, Table};
use utils::time::now_secs_since_epoch as now_secs;

pub const MAX_FOREIGN_MESHES: usize = 256;

#[orca::object(
    table = "mesh_discovery",
    index(
        name = "idx_mesh_discovery_candidate_id",
        columns = ["candidate_id"],
        unique
    )
)]
#[derive(Debug, Clone)]
pub struct DiscoveryRecord {
    #[orca(key)]
    pub pubkey_fp: String,
    pub candidate_id: String,
    #[orca(default = sql("(CAST(strftime('%s', 'now') AS INTEGER))"))]
    pub candidate_minted_at: i64,
    #[orca(clear)]
    pub peer_id: Option<String>,
    pub hostname: String,
    pub addr: String,
    pub port: u16,
    pub state: String,
    #[orca(default = false)]
    pub can_invite: bool,
    pub first_seen_at: i64,
    pub last_seen_at: i64,
    #[orca(clear)]
    pub mesh_id: Option<String>,
    #[orca(clear)]
    pub mesh_fp: Option<String>,
    #[orca(clear)]
    pub mesh_name: Option<String>,
    #[orca(clear)]
    pub api: Option<String>,
    #[orca(clear)]
    pub tls_fp: Option<String>,
    #[orca(clear)]
    pub verified_at: Option<i64>,
}

#[orca::object(
    table = "mesh_pending_offers",
    index(
        name = "idx_mesh_pending_offers_fp",
        columns = ["peer_pubkey_fp", "direction"]
    )
)]
#[derive(Debug, Clone)]
pub struct PendingOfferRecord {
    #[orca(key)]
    pub offer_id: String,
    pub direction: String,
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
    pub code_plain: Option<String>,
    #[orca(default = "")]
    pub candidate_addrs: String,
}

#[orca::object(table = "mesh_join_tokens")]
#[derive(Debug, Clone)]
pub struct JoinTokenRecord {
    #[orca(key)]
    pub token_hash: String,
    pub expires_at: i64,
    pub created_at: i64,
}

#[orca::object(table = "foreign_meshes", conflict(columns = ["mesh_id", "mesh_fp"]))]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ForeignMesh {
    #[orca(key)]
    pub id: String,
    pub mesh_id: String,
    pub mesh_fp: String,
    pub mesh_name: Option<String>,
    #[orca(default = false)]
    pub verified: bool,
    pub first_seen_at: i64,
    pub last_seen_at: i64,
}

type DiscoveredPeers = Table<DiscoveryRecord>;
type Offers = Table<PendingOfferRecord>;
type JoinTokens = Table<JoinTokenRecord>;
type ForeignMeshes = Table<ForeignMesh>;

fn text(value: &str) -> SqlValue {
    SqlValue::Text(value.to_owned())
}

#[must_use]
pub fn hash_code(raw: &str) -> String {
    utils::hash::sha256_hex(raw.as_bytes())
}

#[orca::object(serialize_only, no_schema, verbatim)]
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

impl From<DiscoveryRecord> for DiscoveryRow {
    fn from(r: DiscoveryRecord) -> Self {
        Self {
            pubkey_fp: r.pubkey_fp,
            candidate_id: r.candidate_id,
            peer_id: r.peer_id,
            hostname: r.hostname,
            addr: r.addr,
            port: r.port,
            state: r.state,
            can_invite: r.can_invite,
            first_seen_at: r.first_seen_at,
            last_seen_at: r.last_seen_at,
        }
    }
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

fn others_at_hostname(tx: db::table::Tx<'_>, hostname: &str, pubkey_fp: &str) -> Result<()> {
    for stale in tx.matching::<DiscoveryRecord>(&[("hostname", text(hostname))])? {
        if stale.pubkey_fp != pubkey_fp {
            tx.delete::<DiscoveryRecord, _>(&stale.pubkey_fp)?;
        }
    }
    Ok(())
}

pub fn upsert_discovery(peer: DiscoveredPeer<'_>) -> Result<()> {
    let now = now_secs();
    DiscoveredPeers::writing(|tx| {
        others_at_hostname(tx, peer.hostname, peer.pubkey_fp)?;
        for offer in tx.matching::<PendingOfferRecord>(&[
            ("direction", text("out")),
            ("peer_hostname", text(peer.hostname)),
        ])? {
            if offer.peer_pubkey_fp != peer.pubkey_fp {
                tx.delete::<PendingOfferRecord, _>(&offer.offer_id)?;
            }
        }
        match tx.get::<DiscoveryRecord, _>(peer.pubkey_fp)? {
            Some(known) => {
                tx.update::<DiscoveryRecord, _>(
                    peer.pubkey_fp,
                    &DiscoveryRecordChanges {
                        peer_id: Some(peer.peer_id.map(str::to_owned).or(known.peer_id)),
                        hostname: Some(peer.hostname.to_owned()),
                        addr: Some(peer.addr.to_owned()),
                        port: Some(peer.port),
                        state: Some(peer.state.to_owned()),
                        can_invite: Some(peer.can_invite),
                        last_seen_at: Some(now),
                        ..DiscoveryRecordChanges::default()
                    },
                )?;
            }
            None => tx.insert(&DiscoveryRecord {
                pubkey_fp: peer.pubkey_fp.to_owned(),
                candidate_id: utils::id::new(),
                candidate_minted_at: now,
                peer_id: peer.peer_id.map(str::to_owned),
                hostname: peer.hostname.to_owned(),
                addr: peer.addr.to_owned(),
                port: peer.port,
                state: peer.state.to_owned(),
                can_invite: peer.can_invite,
                first_seen_at: now,
                last_seen_at: now,
                mesh_id: None,
                mesh_fp: None,
                mesh_name: None,
                api: None,
                tls_fp: None,
                verified_at: None,
            })?,
        }
        Ok(())
    })
}

pub fn evict_stale_self(hostname: &str, pubkey_fp: &str) -> Result<()> {
    DiscoveredPeers::writing(|tx| others_at_hostname(tx, hostname, pubkey_fp))
}

pub(crate) fn discovery_records() -> Result<Vec<DiscoveryRecord>> {
    let mut rows = DiscoveredPeers::all()?;
    rows.sort_by_key(|r| std::cmp::Reverse(r.last_seen_at));
    Ok(rows)
}

pub fn list_discovery() -> Result<Vec<DiscoveryRow>> {
    Ok(discovery_records()?.into_iter().map(Into::into).collect())
}

pub fn list_unclaimed_discovery() -> Result<Vec<DiscoveryRow>> {
    Ok(list_discovery()?
        .into_iter()
        .filter(|r| r.state == "unclaimed")
        .collect())
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DiscoveredAdvert<'a> {
    pub mesh_id: Option<&'a str>,
    pub mesh_fp: Option<&'a str>,
    pub mesh_name: Option<&'a str>,
    pub api: Option<&'a str>,
    pub tls_fp: Option<&'a str>,
    pub state: Option<&'a str>,
}

fn owned(value: Option<&str>) -> Option<String> {
    value.map(str::to_owned)
}

pub fn set_discovery_advert(pubkey_fp: &str, advert: DiscoveredAdvert<'_>) -> Result<()> {
    DiscoveredPeers::writing(|tx| {
        let Some(known) = tx.get::<DiscoveryRecord, _>(pubkey_fp)? else {
            return Ok(());
        };
        let unchanged = known.mesh_id.as_deref() == advert.mesh_id
            && known.mesh_fp.as_deref() == advert.mesh_fp
            && known.mesh_name.as_deref() == advert.mesh_name
            && known.api.as_deref() == advert.api
            && known.tls_fp.as_deref() == advert.tls_fp
            && Some(known.state.as_str()) == advert.state;
        tx.update::<DiscoveryRecord, _>(
            pubkey_fp,
            &DiscoveryRecordChanges {
                verified_at: Some(known.verified_at.filter(|_| unchanged)),
                mesh_id: Some(owned(advert.mesh_id)),
                mesh_fp: Some(owned(advert.mesh_fp)),
                mesh_name: Some(owned(advert.mesh_name)),
                api: Some(owned(advert.api)),
                tls_fp: Some(owned(advert.tls_fp)),
                ..DiscoveryRecordChanges::default()
            },
        )?;
        Ok(())
    })
}

pub fn mark_discovery_verified(pubkey_fp: &str) -> Result<()> {
    DiscoveredPeers::update(
        pubkey_fp,
        &DiscoveryRecordChanges {
            verified_at: Some(Some(now_secs())),
            ..DiscoveryRecordChanges::default()
        },
    )?;
    Ok(())
}

pub fn discovery_verified(pubkey_fp: &str) -> Result<bool> {
    Ok(DiscoveredPeers::get(pubkey_fp)?.is_some_and(|r| r.verified_at.is_some()))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SeenForeignMesh<'a> {
    pub mesh_id: &'a str,
    pub mesh_fp: &'a str,
    pub mesh_name: Option<&'a str>,
    pub verified: bool,
}

pub fn upsert_foreign_mesh(seen: SeenForeignMesh<'_>) -> Result<()> {
    let now = now_secs();
    ForeignMeshes::writing(|tx| {
        let known = tx
            .matching::<ForeignMesh>(&[
                ("mesh_id", text(seen.mesh_id)),
                ("mesh_fp", text(seen.mesh_fp)),
            ])?
            .into_iter()
            .next();
        let row = match known {
            Some(known) => ForeignMesh {
                mesh_name: if seen.verified || !known.verified {
                    owned(seen.mesh_name)
                } else {
                    known.mesh_name.clone()
                },
                verified: known.verified || seen.verified,
                last_seen_at: now,
                ..known
            },
            None => ForeignMesh {
                id: utils::id::new(),
                mesh_id: seen.mesh_id.to_owned(),
                mesh_fp: seen.mesh_fp.to_owned(),
                mesh_name: owned(seen.mesh_name),
                verified: seen.verified,
                first_seen_at: now,
                last_seen_at: now,
            },
        };
        tx.upsert(&row)?;
        let mut all = tx.matching::<ForeignMesh>(&[])?;
        all.sort_by(|a, b| {
            b.last_seen_at
                .cmp(&a.last_seen_at)
                .then_with(|| b.id.cmp(&a.id))
        });
        for evicted in all.iter().skip(MAX_FOREIGN_MESHES) {
            tx.delete::<ForeignMesh, _>(&evicted.id)?;
        }
        Ok(())
    })
}

pub fn list_foreign_meshes() -> Result<Vec<ForeignMesh>> {
    let mut rows = ForeignMeshes::all()?;
    rows.sort_by_key(|r| std::cmp::Reverse(r.last_seen_at));
    Ok(rows)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NeighbourRow {
    pub pubkey_fp: String,
    pub candidate_id: String,
    pub peer_id: Option<String>,
    pub hostname: String,
    pub addr: String,
    pub port: u16,
    pub state: String,
    pub mesh_id: Option<String>,
    pub mesh_fp: Option<String>,
    pub mesh_name: Option<String>,
    pub api: Option<String>,
    pub tls_fp: Option<String>,
    pub verified: bool,
    pub last_seen_at: i64,
}

pub fn list_neighbour_rows() -> Result<Vec<NeighbourRow>> {
    Ok(discovery_records()?
        .into_iter()
        .map(|r| NeighbourRow {
            verified: r.verified_at.is_some(),
            pubkey_fp: r.pubkey_fp,
            candidate_id: r.candidate_id,
            peer_id: r.peer_id,
            hostname: r.hostname,
            addr: r.addr,
            port: r.port,
            state: r.state,
            mesh_id: r.mesh_id,
            mesh_fp: r.mesh_fp,
            mesh_name: r.mesh_name,
            api: r.api,
            tls_fp: r.tls_fp,
            last_seen_at: r.last_seen_at,
        })
        .collect())
}

#[orca::object(serialize_only, no_schema, verbatim)]
pub struct PendingOffer {
    pub offer_id: String,
    pub direction: String,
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
    pub code_plain: Option<String>,
    pub candidate_addrs: Vec<String>,
}

fn split_addrs(csv: &str) -> Vec<String> {
    csv.split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect()
}

impl From<PendingOfferRecord> for PendingOffer {
    fn from(r: PendingOfferRecord) -> Self {
        Self {
            candidate_addrs: split_addrs(&r.candidate_addrs),
            offer_id: r.offer_id,
            direction: r.direction,
            peer_pubkey_fp: r.peer_pubkey_fp,
            peer_hostname: r.peer_hostname,
            peer_addr: r.peer_addr,
            peer_port: r.peer_port,
            code_hash: r.code_hash,
            mesh_ca_cert_pem: r.mesh_ca_cert_pem,
            inviter_peer_id: r.inviter_peer_id,
            mesh_id: r.mesh_id,
            expires_at: r.expires_at,
            created_at: r.created_at,
            code_plain: r.code_plain,
        }
    }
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

pub fn insert_pending_offer(offer: NewPendingOffer<'_>) -> Result<()> {
    let now = now_secs();
    Offers::insert(&PendingOfferRecord {
        offer_id: offer.offer_id.to_owned(),
        direction: offer.direction.to_owned(),
        peer_pubkey_fp: offer.peer_pubkey_fp.to_owned(),
        peer_hostname: offer.peer_hostname.to_owned(),
        peer_addr: offer.peer_addr.to_owned(),
        peer_port: offer.peer_port,
        code_hash: offer.code_hash.to_owned(),
        mesh_ca_cert_pem: owned(offer.mesh_ca_cert_pem),
        inviter_peer_id: owned(offer.inviter_peer_id),
        mesh_id: owned(offer.mesh_id),
        expires_at: now + offer.ttl_secs,
        created_at: now,
        code_plain: owned(offer.code_plain),
        candidate_addrs: offer.candidate_addrs.join(","),
    })
}

fn offers(filter: &[(&str, SqlValue)], live: bool) -> Result<Vec<PendingOffer>> {
    let now = now_secs();
    let mut rows: Vec<PendingOfferRecord> = Offers::matching(filter)?
        .into_iter()
        .filter(|o| !live || o.expires_at >= now)
        .collect();
    rows.sort_by_key(|o| std::cmp::Reverse(o.created_at));
    Ok(rows.into_iter().map(Into::into).collect())
}

pub fn list_pending_offers(direction: &str) -> Result<Vec<PendingOffer>> {
    offers(&[("direction", text(direction))], true)
}

fn inbound_by_code(code: &str, live: bool) -> Result<Option<PendingOffer>> {
    Ok(offers(
        &[
            ("direction", text("in")),
            ("code_hash", text(&hash_code(code))),
        ],
        live,
    )?
    .into_iter()
    .next())
}

pub fn find_pending_offer_by_code_any_expiry(code: &str) -> Result<Option<PendingOffer>> {
    inbound_by_code(code, false)
}

pub fn find_pending_offer_by_code(code: &str) -> Result<Option<PendingOffer>> {
    inbound_by_code(code, true)
}

pub fn find_outbound_offer_by_code_and_fp(
    code: &str,
    peer_pubkey_fp: &str,
) -> Result<Option<PendingOffer>> {
    Ok(offers(
        &[
            ("direction", text("out")),
            ("code_hash", text(&hash_code(code))),
            ("peer_pubkey_fp", text(peer_pubkey_fp)),
        ],
        true,
    )?
    .into_iter()
    .next())
}

pub fn delete_pending_offer(offer_id: &str) -> Result<()> {
    Offers::delete(offer_id)?;
    Ok(())
}

pub fn delete_outbound_offers_by_addr(addr: &str) -> Result<u32> {
    Ok(u32::try_from(Offers::delete_matching(&[
        ("direction", text("out")),
        ("peer_addr", text(addr)),
    ])?)?)
}

pub fn delete_outbound_offers_by_fp(peer_pubkey_fp: &str) -> Result<u32> {
    Ok(u32::try_from(Offers::delete_matching(&[
        ("direction", text("out")),
        ("peer_pubkey_fp", text(peer_pubkey_fp)),
    ])?)?)
}

pub fn has_open_outbound_offer(peer_pubkey_fp: &str) -> Result<bool> {
    Ok(!offers(
        &[
            ("direction", text("out")),
            ("peer_pubkey_fp", text(peer_pubkey_fp)),
        ],
        true,
    )?
    .is_empty())
}

pub fn insert_join_token(raw: &str, ttl_secs: i64) -> Result<i64> {
    let now = now_secs();
    let expires_at = now + ttl_secs;
    JoinTokens::insert(&JoinTokenRecord {
        token_hash: hash_code(raw),
        expires_at,
        created_at: now,
    })?;
    Ok(expires_at)
}

pub fn consume_join_token(raw: &str) -> Result<bool> {
    let now = now_secs();
    JoinTokens::writing(|tx| {
        tx.delete_below::<JoinTokenRecord>("expires_at", SqlValue::Integer(now - 1))?;
        tx.delete::<JoinTokenRecord, _>(&hash_code(raw))
    })
}

pub fn join_window_closes_at() -> Result<Option<i64>> {
    let now = now_secs();
    let (tokens, outbound) = db::table::reading(|tx| {
        Ok((
            tx.matching::<JoinTokenRecord>(&[])?,
            tx.matching::<PendingOfferRecord>(&[("direction", text("out"))])?,
        ))
    })?;
    Ok(tokens
        .iter()
        .map(|t| t.expires_at)
        .chain(outbound.iter().map(|o| o.expires_at))
        .filter(|at| *at >= now)
        .max())
}
