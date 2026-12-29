use db::{Column as _, Db, DbError, Entity, Exec, FromRow, Order, Select};
use utils::route::{Route, Routes};

#[derive(Debug, Clone, PartialEq, Eq, FromRow, Entity)]
#[entity(table = "mesh_peers", pk = "peer_id")]
#[has_many(name = "addresses", entity = MeshPeerAddress, fk = "peer_id")]
pub struct MeshPeer {
    pub peer_id: String,
    pub peer_hostname: String,
    pub peer_port: u16,
    pub pubkey_fp: Option<String>,
    pub ca_cert_pem: String,
    pub first_seen_at: i64,
    pub last_seen_at: i64,
    pub departed_at: Option<i64>,
    pub identity_pinned_at: Option<i64>,
    pub bound_envelopes: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, FromRow, Entity)]
#[entity(table = "mesh_peer_addresses", pk = "uuidv7")]
#[belongs_to(name = "peer", entity = MeshPeer, fk = "peer_id")]
pub struct MeshPeerAddress {
    pub peer_id: String,
    pub kind: String,
    pub value: String,
    pub source: String,
    pub last_seen_at: i64,
    pub uuidv7: Option<String>,
}

impl From<&MeshPeerAddress> for Route {
    fn from(a: &MeshPeerAddress) -> Self {
        Self::learned(&a.kind, &a.value, &a.source, a.last_seen_at)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PeerStatus {
    Active,
    Departed,
}

impl PeerStatus {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Departed => "departed",
        }
    }
}

#[derive::orca_struct(no_schema, verbatim)]
pub struct PeerSummary {
    pub peer_id: String,
    pub hostname: String,
    pub addr: String,
    pub port: u16,
    pub last_seen_at: i64,
    pub status: PeerStatus,
    #[serde(default)]
    pub routes: Routes,
    #[serde(default)]
    pub pubkey_fp: Option<String>,
}

fn routes_of(mut addresses: Vec<MeshPeerAddress>) -> Routes {
    addresses.sort_by(|a, b| a.kind.cmp(&b.kind).then_with(|| a.value.cmp(&b.value)));
    Routes::from(addresses.iter().map(Route::from).collect::<Vec<_>>())
}

fn summarize(peer: MeshPeer, addresses: Vec<MeshPeerAddress>) -> PeerSummary {
    let routes = routes_of(addresses);
    PeerSummary {
        addr: routes
            .primary()
            .map(|r| r.value.clone())
            .unwrap_or_default(),
        port: peer.peer_port,
        status: if peer.departed_at.is_some() {
            PeerStatus::Departed
        } else {
            PeerStatus::Active
        },
        peer_id: peer.peer_id,
        hostname: peer.peer_hostname,
        last_seen_at: peer.last_seen_at,
        routes,
        pubkey_fp: peer.pubkey_fp,
    }
}

fn peers_by_recency() -> Select<'static, MeshPeer> {
    MeshPeer::select()
        .order(MeshPeerCol::LastSeenAt, Order::Desc)
        .order(MeshPeerCol::PeerId, Order::Asc)
}

pub fn peer_summaries_plan(ex: &impl Exec) -> Result<String, DbError> {
    peers_by_recency().explain(ex)
}

pub fn peer_summaries(ex: &impl Exec) -> Result<Vec<PeerSummary>, DbError> {
    let peers = peers_by_recency().all(ex)?;
    let addresses = MeshPeer::load_addresses(ex, &peers)?;
    Ok(peers
        .into_iter()
        .zip(addresses)
        .map(|(p, a)| summarize(p, a))
        .collect())
}

pub async fn list_peer_summaries() -> Result<Vec<PeerSummary>, DbError> {
    Db::process().read_tx(|tx| peer_summaries(tx)).await
}

pub fn list_peer_summaries_blocking() -> Result<Vec<PeerSummary>, DbError> {
    Db::process().blocking()?.read_tx(|tx| peer_summaries(tx))
}

fn now() -> i64 {
    utils::time::now_secs_since_epoch()
}

pub fn mark_bound_envelopes(ex: &impl Exec, peer_id: &str) -> Result<(), DbError> {
    ex.write(
        db::sql!("UPDATE mesh_peers SET bound_envelopes = 1 WHERE peer_id = ?1"),
        &db::params![peer_id],
    )
    .map(drop)
}

pub fn advertises_bound_envelopes(ex: &impl Exec, peer_id: &str) -> Result<bool, DbError> {
    Ok(MeshPeer::find(ex, peer_id)?.is_some_and(|p| p.bound_envelopes))
}

pub fn members_without_bound_envelopes(ex: &impl Exec) -> Result<Vec<String>, DbError> {
    Ok(MeshPeer::filter(MeshPeerCol::DepartedAt.is_null())
        .filter(MeshPeerCol::BoundEnvelopes.eq(&false))
        .all(ex)?
        .into_iter()
        .map(|p| p.peer_id)
        .collect())
}

pub fn pin_peer_identity(ex: &impl Exec, peer_id: &str) -> Result<(), DbError> {
    ex.write(
        db::sql!(
            "UPDATE mesh_peers SET identity_pinned_at = ?1 "
            "WHERE peer_id = ?2 AND identity_pinned_at IS NULL"
        ),
        &db::params![now(), peer_id],
    )
    .map(drop)
}

pub fn unpin_peer_identity(ex: &impl Exec, peer_id: &str) -> Result<bool, DbError> {
    Ok(ex.write(
        db::sql!(
            "UPDATE mesh_peers SET identity_pinned_at = NULL "
            "WHERE peer_id = ?1 AND identity_pinned_at IS NOT NULL"
        ),
        &db::params![peer_id],
    )? > 0)
}

pub fn is_peer_identity_pinned(ex: &impl Exec, peer_id: &str) -> Result<bool, DbError> {
    Ok(MeshPeer::find(ex, peer_id)?.is_some_and(|p| p.identity_pinned_at.is_some()))
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: &str = "019f0000-0000-7000-8000-000000000001";
    const B: &str = "019f0000-0000-7000-8000-000000000002";

    fn peer(id: &str, last_seen_at: i64) -> MeshPeer {
        MeshPeer {
            peer_id: id.to_owned(),
            peer_hostname: format!("host-{last_seen_at}"),
            peer_port: 12002,
            pubkey_fp: None,
            ca_cert_pem: String::new(),
            first_seen_at: 1,
            last_seen_at,
            departed_at: None,
            identity_pinned_at: None,
            bound_envelopes: false,
        }
    }

    fn address(peer_id: &str, kind: &str, value: &str) -> MeshPeerAddress {
        MeshPeerAddress {
            peer_id: peer_id.to_owned(),
            kind: kind.to_owned(),
            value: value.to_owned(),
            source: "test".to_owned(),
            last_seen_at: 1,
            uuidv7: None,
        }
    }

    fn with_roster(f: impl FnOnce(&db::BlockingDb)) {
        let dir = tempfile::tempdir().unwrap();
        db::with_thread_db_path(&dir.path().join("orca.db"), || {
            f(&Db::process().blocking().unwrap());
        });
    }

    #[test]
    fn summaries_load_every_peer_with_its_routes_in_one_batch() {
        with_roster(|db| {
            peer(A, 10).insert(db).unwrap();
            let mut departed = peer(B, 20);
            departed.departed_at = Some(30);
            departed.insert(db).unwrap();
            address(A, "lan_v4", "10.0.0.9").insert(db).unwrap();
            address(A, "lan_v4", "10.0.0.1").insert(db).unwrap();
            let summaries = peer_summaries(db).unwrap();
            let ids: Vec<(&str, PeerStatus)> = summaries
                .iter()
                .map(|s| (s.peer_id.as_str(), s.status))
                .collect();
            assert_eq!(ids, [(B, PeerStatus::Departed), (A, PeerStatus::Active)]);
            let a = summaries.iter().find(|s| s.peer_id == A).unwrap();
            let values: Vec<&str> = a.routes.iter().map(|r| r.value.as_str()).collect();
            assert_eq!(values, ["10.0.0.1", "10.0.0.9"]);
            assert_eq!(a.addr, "10.0.0.1");
            assert!(
                MeshPeerAddress::all(db)
                    .unwrap()
                    .iter()
                    .all(|r| r.uuidv7.is_some())
            );
            let owners =
                MeshPeerAddress::load_peer(db, &MeshPeerAddress::all(db).unwrap()).unwrap();
            assert!(
                owners
                    .iter()
                    .all(|p| p.as_ref().is_some_and(|p| p.peer_id == A))
            );
        });
    }

    #[test]
    fn a_port_out_of_range_is_a_decode_error() {
        with_roster(|db| {
            peer(A, 1).insert(db).unwrap();
            db.write(
                db::sql!("UPDATE mesh_peers SET peer_port = 70000 WHERE peer_id = ?1"),
                &db::params![A],
            )
            .unwrap();
            assert!(matches!(peer_summaries(db), Err(DbError::Decode { .. })));
        });
    }

    #[test]
    fn peers_with_equal_last_seen_order_by_peer_id() {
        with_roster(|db| {
            peer(B, 5).insert(db).unwrap();
            peer(A, 5).insert(db).unwrap();
            let ids: Vec<String> = peer_summaries(db)
                .unwrap()
                .into_iter()
                .map(|s| s.peer_id)
                .collect();
            assert_eq!(ids, [A.to_owned(), B.to_owned()]);
        });
    }

    #[test]
    fn bound_envelope_support_is_sticky_and_listed() {
        with_roster(|db| {
            peer(A, 1).insert(db).unwrap();
            peer(B, 2).insert(db).unwrap();
            mark_bound_envelopes(db, A).unwrap();
            assert!(advertises_bound_envelopes(db, A).unwrap());
            assert!(!advertises_bound_envelopes(db, "missing").unwrap());
            assert_eq!(members_without_bound_envelopes(db).unwrap(), [B.to_owned()]);
        });
    }

    #[test]
    fn identity_pins_stick_until_cleared() {
        with_roster(|db| {
            peer(A, 1).insert(db).unwrap();
            assert!(!is_peer_identity_pinned(db, A).unwrap());
            assert!(!unpin_peer_identity(db, A).unwrap());
            pin_peer_identity(db, A).unwrap();
            let pinned_at = MeshPeer::find(db, A).unwrap().unwrap().identity_pinned_at;
            pin_peer_identity(db, A).unwrap();
            assert_eq!(
                MeshPeer::find(db, A).unwrap().unwrap().identity_pinned_at,
                pinned_at
            );
            assert!(unpin_peer_identity(db, A).unwrap());
            assert!(!is_peer_identity_pinned(db, A).unwrap());
        });
    }
}
