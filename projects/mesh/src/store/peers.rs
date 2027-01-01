use anyhow::Result;
use db::table::{SqlValue, Table, Tx};
use utils::route::{Route, Routes};
use utils::time::now_secs_since_epoch as now_secs;

use super::discovery::{DiscoveryRecord, PendingOfferRecord};

#[orca::object(table = "mesh_peers")]
#[derive(Debug, Clone)]
pub struct PeerRecord {
    #[orca(key)]
    pub peer_id: String,
    pub peer_hostname: String,
    #[orca(default = 12002)]
    pub peer_port: u16,
    pub pubkey_fp: Option<String>,
    pub ca_cert_pem: String,
    pub first_seen_at: i64,
    pub last_seen_at: i64,
    #[orca(clear)]
    pub departed_at: Option<i64>,
    #[orca(clear)]
    pub identity_pinned_at: Option<i64>,
    #[orca(default = false)]
    pub bound_envelopes: bool,
}

#[orca::object(
    table = "mesh_peer_addresses",
    key = ["peer_id", "kind", "value"],
    index(name = "idx_mesh_peer_addresses_peer", columns = ["peer_id"]),
    index(name = "idx_mesh_peer_addresses_uuidv7", columns = ["uuidv7"], unique),
    trigger(
        name = "mesh_peer_addresses_uuidv7_autofill",
        sql = "CREATE TRIGGER mesh_peer_addresses_uuidv7_autofill\nAFTER INSERT ON mesh_peer_addresses\nWHEN NEW.uuidv7 IS NULL\nBEGIN\n    UPDATE mesh_peer_addresses SET uuidv7 = uuidv7() WHERE rowid = NEW.rowid;\nEND"
    )
)]
#[derive(Debug, Clone)]
pub struct PeerAddressRecord {
    #[orca(references = PeerRecord)]
    pub peer_id: String,
    pub kind: String,
    pub value: String,
    pub source: String,
    pub last_seen_at: i64,
    #[orca(auto)]
    pub uuidv7: Option<String>,
}

type Peers = Table<PeerRecord>;
type PeerAddresses = Table<PeerAddressRecord>;

fn text(value: &str) -> SqlValue {
    SqlValue::Text(value.to_owned())
}

fn by_peer(peer_id: &str) -> [(&'static str, SqlValue); 1] {
    [("peer_id", text(peer_id))]
}

#[orca::object(serialize_only, no_schema, verbatim)]
pub struct PeerRow {
    pub peer_id: String,
    pub peer_hostname: String,
    pub peer_addr: String,
    pub peer_port: u16,
    pub pubkey_fp: Option<String>,
    pub first_seen_at: i64,
    pub last_seen_at: i64,
    pub departed_at: Option<i64>,
}

#[orca::object(no_schema, verbatim)]
pub struct PeerSummary {
    pub peer_id: String,
    pub hostname: String,
    pub addr: String,
    pub port: u16,
    pub last_seen_at: i64,
    pub status: String,
    #[orca(default)]
    pub routes: Routes,
    pub pubkey_fp: Option<String>,
}

pub use db::ports::EPHEMERAL_PORT_FLOOR;

#[must_use]
pub const fn dialable_port(reported: u16, fallback: u16) -> u16 {
    if reported != 0 && reported < EPHEMERAL_PORT_FLOOR {
        reported
    } else {
        fallback
    }
}

fn route_rank(kind: &str) -> u8 {
    match kind {
        "lan_v4" => 0,
        "lan_v6" => 1,
        "tailscale_v4" => 2,
        "tailscale_v6" => 3,
        _ => 4,
    }
}

fn primary_address<'a>(
    addresses: &'a [PeerAddressRecord],
    peer_id: &str,
) -> Option<&'a PeerAddressRecord> {
    addresses
        .iter()
        .filter(|a| a.peer_id == peer_id)
        .min_by(|a, b| {
            route_rank(&a.kind)
                .cmp(&route_rank(&b.kind))
                .then_with(|| a.value.cmp(&b.value))
        })
}

fn newest_first(peers: &mut [PeerRecord]) {
    peers.sort_by_key(|p| std::cmp::Reverse(p.last_seen_at));
}

fn routes_of(addresses: &[PeerAddressRecord], peer_id: &str) -> Routes {
    let mut rows: Vec<&PeerAddressRecord> =
        addresses.iter().filter(|a| a.peer_id == peer_id).collect();
    rows.sort_by(|a, b| a.kind.cmp(&b.kind).then_with(|| a.value.cmp(&b.value)));
    Routes::from(
        rows.into_iter()
            .map(|r| Route::learned(&r.kind, &r.value, &r.source, r.last_seen_at))
            .collect::<Vec<_>>(),
    )
}

pub fn peer_addresses(peer_id: &str) -> Result<Routes> {
    Ok(routes_of(
        &PeerAddresses::matching(&by_peer(peer_id))?,
        peer_id,
    ))
}

fn address_record(peer_id: &str, kind: &str, value: &str, source: &str) -> PeerAddressRecord {
    PeerAddressRecord {
        peer_id: peer_id.to_owned(),
        kind: kind.to_owned(),
        value: value.to_owned(),
        source: source.to_owned(),
        last_seen_at: now_secs(),
        uuidv7: None,
    }
}

pub fn upsert_peer_address(peer_id: &str, kind: &str, value: &str, source: &str) -> Result<()> {
    PeerAddresses::upsert(&address_record(peer_id, kind, value, source))
}

fn peer_rows(
    mut peers: Vec<PeerRecord>,
    addresses: &[PeerAddressRecord],
    discovery: &[DiscoveryRecord],
) -> Vec<PeerRow> {
    let mesh_port = db::ports::mesh_port();
    newest_first(&mut peers);
    peers
        .into_iter()
        .map(|p| {
            let addr = primary_address(addresses, &p.peer_id).map(|a| a.value.clone());
            let discovered = addr
                .as_deref()
                .and_then(|addr| discovery.iter().find(|d| d.addr == addr));
            PeerRow {
                peer_hostname: discovered.map_or(p.peer_hostname, |d| d.hostname.clone()),
                peer_addr: addr.unwrap_or_default(),
                peer_port: dialable_port(p.peer_port, mesh_port),
                pubkey_fp: p.pubkey_fp,
                first_seen_at: p.first_seen_at,
                last_seen_at: p.last_seen_at,
                departed_at: p.departed_at,
                peer_id: p.peer_id,
            }
        })
        .collect()
}

type RosterRows = (
    Vec<PeerRecord>,
    Vec<PeerAddressRecord>,
    Vec<DiscoveryRecord>,
);

fn read_roster() -> Result<RosterRows> {
    db::table::reading(|tx| {
        Ok((
            tx.matching::<PeerRecord>(&[])?,
            tx.matching::<PeerAddressRecord>(&[])?,
            tx.matching::<DiscoveryRecord>(&[])?,
        ))
    })
}

pub fn list_peers() -> Result<Vec<PeerRow>> {
    let (peers, addresses, discovery) = read_roster()?;
    Ok(peer_rows(peers, &addresses, &discovery))
}

pub(crate) fn peers_with_routes() -> Result<Vec<(PeerRow, Routes)>> {
    let (peers, addresses, discovery) = read_roster()?;
    Ok(peer_rows(peers, &addresses, &discovery)
        .into_iter()
        .map(|p| {
            let routes = routes_of(&addresses, &p.peer_id);
            (p, routes)
        })
        .collect())
}

pub fn list_peer_summaries() -> Result<Vec<PeerSummary>> {
    let (mut peers, addresses) = db::table::reading(|tx| {
        Ok((
            tx.matching::<PeerRecord>(&[])?,
            tx.matching::<PeerAddressRecord>(&[])?,
        ))
    })?;
    newest_first(&mut peers);
    Ok(peers
        .into_iter()
        .map(|p| {
            let routes = routes_of(&addresses, &p.peer_id);
            PeerSummary {
                addr: routes
                    .primary()
                    .map(|r| r.value.clone())
                    .unwrap_or_default(),
                status: if p.departed_at.is_some() {
                    "departed"
                } else {
                    "active"
                }
                .to_owned(),
                hostname: p.peer_hostname,
                port: p.peer_port,
                last_seen_at: p.last_seen_at,
                routes,
                pubkey_fp: p.pubkey_fp,
                peer_id: p.peer_id,
            }
        })
        .collect())
}

pub fn roster_addresses() -> Result<Vec<String>> {
    let (peers, addresses) = db::table::reading(|tx| {
        Ok((
            tx.matching::<PeerRecord>(&[])?,
            tx.matching::<PeerAddressRecord>(&[])?,
        ))
    })?;
    let mut roster: Vec<String> = addresses
        .into_iter()
        .filter(|a| {
            peers
                .iter()
                .any(|p| p.peer_id == a.peer_id && p.departed_at.is_none())
        })
        .map(|a| a.value)
        .collect();
    roster.sort();
    roster.dedup();
    Ok(roster)
}

pub fn repair_undialable_peer_ports(mesh_port: u16) -> Result<usize> {
    Peers::writing(|tx| {
        let mut repaired = 0;
        for peer in tx.matching::<PeerRecord>(&[])? {
            if peer.peer_port == 0 || peer.peer_port >= EPHEMERAL_PORT_FLOOR {
                tx.update::<PeerRecord, _>(
                    &peer.peer_id,
                    &PeerRecordChanges {
                        peer_port: Some(mesh_port),
                        ..PeerRecordChanges::default()
                    },
                )?;
                repaired += 1;
            }
        }
        Ok(repaired)
    })
}

#[derive(Debug, Clone, Copy)]
pub struct PeerEndpoint<'a> {
    pub peer_id: &'a str,
    pub hostname: &'a str,
    pub addr: &'a str,
    pub port: u16,
}

fn addr_route_kind(addr: &str) -> &'static str {
    if addr.contains(':') {
        "lan_v6"
    } else {
        "lan_v4"
    }
}

pub fn upsert_peer(
    peer: PeerEndpoint<'_>,
    pubkey_fp: Option<&str>,
    ca_cert_pem: &str,
) -> Result<()> {
    if !utils::id::is_uuidv7(peer.peer_id) {
        anyhow::bail!(
            "refusing to persist peer identity {:?}: not a canonical uuidv7 (all ids must be uuidv7)",
            peer.peer_id
        );
    }
    let now = now_secs();
    Peers::writing(|tx| {
        match tx.get::<PeerRecord, _>(peer.peer_id)? {
            Some(known) => {
                tx.update::<PeerRecord, _>(
                    peer.peer_id,
                    &PeerRecordChanges {
                        peer_hostname: Some(peer.hostname.to_owned()),
                        peer_port: Some(peer.port),
                        pubkey_fp: pubkey_fp.map(str::to_owned).or(known.pubkey_fp),
                        last_seen_at: Some(now),
                        departed_at: Some(None),
                        ..PeerRecordChanges::default()
                    },
                )?;
            }
            None => tx.insert(&PeerRecord {
                peer_id: peer.peer_id.to_owned(),
                peer_hostname: peer.hostname.to_owned(),
                peer_port: peer.port,
                pubkey_fp: pubkey_fp.map(str::to_owned),
                ca_cert_pem: ca_cert_pem.to_owned(),
                first_seen_at: now,
                last_seen_at: now,
                departed_at: None,
                identity_pinned_at: None,
                bound_envelopes: false,
            })?,
        }
        if !peer.addr.is_empty() {
            tx.upsert(&address_record(
                peer.peer_id,
                addr_route_kind(peer.addr),
                peer.addr,
                "bootstrap",
            ))?;
        }
        Ok(())
    })
}

pub fn cleanup_unknown_stub_at(peer_addr: &str) -> Result<()> {
    Peers::writing(|tx| {
        let stub = tx.count::<PeerAddressRecord>(&[
            ("peer_id", text("unknown")),
            ("value", text(peer_addr)),
        ])? > 0;
        if stub {
            tx.delete::<PeerRecord, _>("unknown")?;
        }
        Ok(())
    })
}

fn merge_peer_rows(tx: Tx<'_>, canonical_id: &str, stale_ids: &[String]) -> Result<()> {
    for stale in stale_ids.iter().filter(|s| *s != canonical_id) {
        for address in tx.matching::<PeerAddressRecord>(&by_peer(stale))? {
            tx.insert_new(&PeerAddressRecord {
                peer_id: canonical_id.to_owned(),
                uuidv7: None,
                ..address
            })?;
        }
        tx.delete_matching::<PeerAddressRecord>(&by_peer(stale))?;
        tx.delete::<PeerRecord, _>(stale)?;
    }
    tx.update::<PeerRecord, _>(
        canonical_id,
        &PeerRecordChanges {
            last_seen_at: Some(now_secs()),
            ..PeerRecordChanges::default()
        },
    )?;
    Ok(())
}

fn fold_newest(tx: Tx<'_>, mut group: Vec<PeerRecord>) -> Result<u32> {
    if group.len() < 2 {
        return Ok(0);
    }
    group.sort_by(|a, b| {
        b.last_seen_at
            .cmp(&a.last_seen_at)
            .then_with(|| a.peer_id.cmp(&b.peer_id))
    });
    let Some((newest, rest)) = group.split_first() else {
        return Ok(0);
    };
    let stale: Vec<String> = rest.iter().map(|p| p.peer_id.clone()).collect();
    merge_peer_rows(tx, &newest.peer_id, &stale)?;
    Ok(u32::try_from(stale.len())?)
}

pub fn converge_peer_identity(peer_id: &str, peer_addr: &str) -> Result<u32> {
    if peer_addr.is_empty() {
        return Ok(0);
    }
    Peers::writing(|tx| {
        let Some(own_fp) = tx.get::<PeerRecord, _>(peer_id)?.and_then(|p| p.pubkey_fp) else {
            return Ok(0);
        };
        let at_addr = tx.matching::<PeerAddressRecord>(&[("value", text(peer_addr))])?;
        let group: Vec<PeerRecord> = tx
            .matching::<PeerRecord>(&[])?
            .into_iter()
            .filter(|p| {
                p.departed_at.is_none()
                    && p.pubkey_fp.as_deref() == Some(own_fp.as_str())
                    && at_addr.iter().any(|a| a.peer_id == p.peer_id)
            })
            .collect();
        fold_newest(tx, group)
    })
}

pub fn dedup_same_identity_rows() -> Result<u32> {
    Peers::writing(|tx| {
        let addresses = tx.matching::<PeerAddressRecord>(&[])?;
        let mut groups: std::collections::BTreeMap<(String, String), Vec<PeerRecord>> =
            std::collections::BTreeMap::new();
        for peer in tx.matching::<PeerRecord>(&[])? {
            if peer.departed_at.is_some() {
                continue;
            }
            let Some(fp) = peer.pubkey_fp.clone() else {
                continue;
            };
            let Some(addr) = primary_address(&addresses, &peer.peer_id)
                .map(|a| a.value.clone())
                .filter(|v| !v.is_empty())
            else {
                continue;
            };
            groups.entry((addr, fp)).or_default().push(peer);
        }
        let mut retired = 0u32;
        for group in groups.into_values() {
            retired = retired.saturating_add(fold_newest(tx, group)?);
        }
        Ok(retired)
    })
}

fn peer(peer_id: &str) -> Result<Option<PeerRecord>> {
    Peers::get(peer_id)
}

pub fn pinned_pubkey_fp(peer_id: &str) -> Result<Option<String>> {
    Ok(peer(peer_id)?
        .filter(|p| p.departed_at.is_none())
        .and_then(|p| p.pubkey_fp))
}

pub fn peer_exists(peer_id: &str) -> Result<bool> {
    Ok(peer(peer_id)?.is_some())
}

pub fn peer_pubkey_fp_raw(peer_id: &str) -> Result<Option<Option<String>>> {
    Ok(peer(peer_id)?.map(|p| p.pubkey_fp))
}

pub fn repin_peer_identity(peer_id: &str, pubkey_fp: &str) -> Result<bool> {
    Ok(Peers::update_matching(
        &[("peer_id", text(peer_id)), ("departed_at", SqlValue::Null)],
        &PeerRecordChanges {
            pubkey_fp: Some(pubkey_fp.to_owned()),
            ..PeerRecordChanges::default()
        },
    )? > 0)
}

pub fn pin_peer_identity(peer_id: &str) -> Result<()> {
    Peers::update_matching(
        &[
            ("peer_id", text(peer_id)),
            ("identity_pinned_at", SqlValue::Null),
        ],
        &PeerRecordChanges {
            identity_pinned_at: Some(Some(now_secs())),
            ..PeerRecordChanges::default()
        },
    )?;
    Ok(())
}

pub fn unpin_peer_identity(peer_id: &str) -> Result<bool> {
    Peers::writing(|tx| {
        let pinned = tx
            .get::<PeerRecord, _>(peer_id)?
            .is_some_and(|p| p.identity_pinned_at.is_some());
        if pinned {
            tx.update::<PeerRecord, _>(
                peer_id,
                &PeerRecordChanges {
                    identity_pinned_at: Some(None),
                    ..PeerRecordChanges::default()
                },
            )?;
        }
        Ok(pinned)
    })
}

pub fn is_peer_identity_pinned(peer_id: &str) -> Result<bool> {
    Ok(peer(peer_id)?.is_some_and(|p| p.identity_pinned_at.is_some()))
}

pub fn mark_peer_departed(peer_id: &str) -> Result<()> {
    let now = now_secs();
    Peers::update(
        peer_id,
        &PeerRecordChanges {
            departed_at: Some(Some(now)),
            last_seen_at: Some(now),
            ..PeerRecordChanges::default()
        },
    )?;
    Ok(())
}

pub fn unmark_peer_departed(peer_id: &str) -> Result<bool> {
    Peers::writing(|tx| {
        let departed = tx
            .get::<PeerRecord, _>(peer_id)?
            .is_some_and(|p| p.departed_at.is_some());
        if departed {
            tx.update::<PeerRecord, _>(
                peer_id,
                &PeerRecordChanges {
                    departed_at: Some(None),
                    last_seen_at: Some(now_secs()),
                    ..PeerRecordChanges::default()
                },
            )?;
        }
        Ok(departed)
    })
}

pub fn forget_peer(peer_id: &str) -> Result<u32> {
    let removed = Peers::writing(|tx| {
        let removed = usize::from(tx.delete::<PeerRecord, _>(peer_id)?)
            + tx.delete_matching::<DiscoveryRecord>(&by_peer(peer_id))?
            + tx.delete_matching::<PendingOfferRecord>(&[("inviter_peer_id", text(peer_id))])?;
        tx.tombstone::<PeerRecord>("peer_id", peer_id, utils::time::now_millis_since_epoch())?;
        Ok(removed)
    })?;
    super::legacy_ids::rescan_legacy_ids();
    Ok(u32::try_from(removed).unwrap_or(u32::MAX))
}

pub fn write_forget_tombstone(peer_id: &str) -> Result<()> {
    db::table::in_transaction(|tx| {
        tx.tombstone::<PeerRecord>("peer_id", peer_id, utils::time::now_millis_since_epoch())
    })
}

pub fn clear_forget_tombstone(peer_id: &str) -> Result<()> {
    db::table::in_transaction(|tx| {
        tx.untombstone::<PeerRecord>("peer_id", peer_id, utils::time::now_millis_since_epoch())
    })
}

pub fn is_peer_forgotten(peer_id: &str) -> Result<bool> {
    db::table::reading(|tx| {
        tx.is_tombstoned::<PeerRecord>(peer_id, utils::time::now_millis_since_epoch())
    })
}

pub fn is_peer_departed(peer_id: &str) -> Result<bool> {
    Ok(peer(peer_id)?.is_some_and(|p| p.departed_at.is_some()))
}

pub fn is_active_member(peer_id: &str) -> Result<bool> {
    Ok(peer(peer_id)?.is_some_and(|p| p.departed_at.is_none()) && !is_peer_forgotten(peer_id)?)
}

pub fn mark_bound_envelopes(peer_id: &str) -> Result<()> {
    Peers::update(
        peer_id,
        &PeerRecordChanges {
            bound_envelopes: Some(true),
            ..PeerRecordChanges::default()
        },
    )?;
    Ok(())
}

pub fn advertises_bound_envelopes(peer_id: &str) -> Result<bool> {
    Ok(peer(peer_id)?.is_some_and(|p| p.bound_envelopes))
}

pub fn members_without_bound_envelopes() -> Result<Vec<String>> {
    Ok(Peers::matching(&[
        ("departed_at", SqlValue::Null),
        ("bound_envelopes", SqlValue::Integer(0)),
    ])?
    .into_iter()
    .map(|p| p.peer_id)
    .collect())
}
