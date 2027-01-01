use anyhow::Result;
use db::table::{SqlValue, Table, TableRow, Tx};
use utils::time::now_secs_since_epoch as now_secs;

use super::discovery::{DiscoveryRecord, PendingOfferRecord};
use super::peers::PeerRecord;

const SELF_ROW: i64 = 1;

#[orca::object(table = "mesh_self")]
#[derive(Debug, Clone)]
pub struct MeshSelfRecord {
    #[orca(key)]
    pub id: i64,
    #[orca(default = false)]
    pub secure: bool,
    #[orca(clear)]
    pub mesh_id: Option<String>,
    #[orca(clear)]
    pub ca_previous_expires_at: Option<i64>,
    pub set_at: i64,
}

#[orca::object(table = "mesh_demotion")]
#[derive(Debug, Clone, Copy)]
pub struct DemotionRecord {
    #[orca(key)]
    pub id: i64,
    pub demoted_at: i64,
}

#[orca::object(
    table = "mesh_seen_nonces",
    index(name = "idx_mesh_seen_nonces_expires_at", columns = ["expires_at"])
)]
#[derive(Debug, Clone)]
pub struct SeenNonceRecord {
    #[orca(key)]
    pub nonce: String,
    pub method: String,
    pub sender: String,
    pub expires_at: i64,
}

#[orca::object(table = "mesh_nonce_counts")]
#[derive(Debug, Clone)]
pub struct NonceCountRecord {
    #[orca(key)]
    pub scope: String,
    pub n: i64,
}

type MeshSelf = Table<MeshSelfRecord>;

fn own_row() -> Result<Option<MeshSelfRecord>> {
    MeshSelf::get(&SELF_ROW)
}

fn set_self(tx: Tx<'_>, change: impl FnOnce(MeshSelfRecord) -> MeshSelfRecord) -> Result<()> {
    let now = now_secs();
    let known = tx
        .get::<MeshSelfRecord, _>(&SELF_ROW)?
        .unwrap_or(MeshSelfRecord {
            id: SELF_ROW,
            secure: false,
            mesh_id: None,
            ca_previous_expires_at: None,
            set_at: now,
        });
    tx.upsert(&MeshSelfRecord {
        set_at: now,
        ..change(known)
    })
}

pub fn get_secure() -> Result<bool> {
    Ok(own_row()?.is_some_and(|r| r.secure))
}

pub fn set_secure(secure: bool) -> Result<()> {
    MeshSelf::writing(|tx| {
        set_self(tx, |r| MeshSelfRecord { secure, ..r })?;
        if !secure {
            tx.upsert(&DemotionRecord {
                id: SELF_ROW,
                demoted_at: now_secs(),
            })?;
        }
        Ok(())
    })
}

pub fn get_mesh_id() -> Result<Option<String>> {
    Ok(own_row()?.and_then(|r| r.mesh_id))
}

pub fn set_mesh_id(mesh_id: &str) -> Result<()> {
    MeshSelf::writing(|tx| {
        set_self(tx, |r| MeshSelfRecord {
            mesh_id: Some(mesh_id.to_owned()),
            ..r
        })
    })
}

pub fn get_ca_previous_expires_at() -> Result<Option<i64>> {
    Ok(own_row()?.and_then(|r| r.ca_previous_expires_at))
}

pub fn set_ca_previous_expires_at(expires_at: Option<i64>) -> Result<()> {
    MeshSelf::writing(|tx| {
        set_self(tx, |r| MeshSelfRecord {
            ca_previous_expires_at: expires_at,
            ..r
        })
    })
}

pub fn wipe_mesh_membership() -> Result<()> {
    db::table::writing_tables(
        &[
            PeerRecord::TABLE,
            PendingOfferRecord::TABLE,
            DiscoveryRecord::TABLE,
            MeshSelfRecord::TABLE,
        ],
        |tx| {
            tx.delete_matching::<PeerRecord>(&[])?;
            tx.delete_matching::<PendingOfferRecord>(&[])?;
            tx.delete_matching::<DiscoveryRecord>(&[])?;
            tx.delete_matching::<MeshSelfRecord>(&[])?;
            Ok(())
        },
    )?;
    super::legacy_ids::rescan_legacy_ids();
    Ok(())
}

pub const MESH_NONCE_HORIZON_SECS: i64 = 900;
pub const MESH_NONCE_PRUNE_MARGIN_SECS: i64 = 300;
pub const MESH_NONCE_CAP: i64 = 100_000;
pub const MESH_NONCE_EXEC_CAP: i64 = 80_000;
pub const MESH_NONCE_SENDER_CAP: i64 = 10_000;
pub const MESH_EXEC_NONCE_METHOD: &str = "mesh/exec";
pub const MESH_PROMOTE_NONCE_METHOD: &str = "mesh/promote";

#[derive(Debug, Clone, Copy)]
pub struct MeshNonce<'a> {
    pub method: &'a str,
    pub sender: &'a str,
    pub nonce: &'a str,
    pub expires_at: i64,
}

pub fn record_mesh_nonce(record: MeshNonce<'_>, now: i64) -> Result<bool> {
    db::table::in_transaction(|tx| record_nonce_in(tx, record, now))
}

fn nonce_count(tx: Tx<'_>, scope: &str) -> Result<i64> {
    Ok(tx.get::<NonceCountRecord, _>(scope)?.map_or(0, |c| c.n))
}

fn bump_nonce_count(tx: Tx<'_>, scope: &str, by: i64) -> Result<()> {
    let n = (nonce_count(tx, scope)? + by).max(0);
    tx.upsert(&NonceCountRecord {
        scope: scope.to_owned(),
        n,
    })
}

fn nonce_scopes(method: &str, sender: &str) -> Vec<String> {
    let mut scopes = vec!["all".to_owned(), format!("sender:{sender}")];
    if method == MESH_EXEC_NONCE_METHOD {
        scopes.push("exec".to_owned());
    }
    scopes
}

fn prune_nonces(tx: Tx<'_>, now: i64) -> Result<()> {
    let cutoff = now - MESH_NONCE_PRUNE_MARGIN_SECS;
    let mut expired: std::collections::BTreeMap<(String, String), i64> =
        std::collections::BTreeMap::new();
    for seen in tx.below::<SeenNonceRecord>("expires_at", SqlValue::Integer(cutoff))? {
        *expired.entry((seen.method, seen.sender)).or_default() += 1;
    }
    for ((method, sender), n) in &expired {
        for scope in nonce_scopes(method, sender) {
            bump_nonce_count(tx, &scope, -n)?;
        }
    }
    tx.delete_below::<SeenNonceRecord>("expires_at", SqlValue::Integer(cutoff))?;
    tx.delete_below::<NonceCountRecord>("n", SqlValue::Integer(0))?;
    Ok(())
}

fn record_nonce_in(tx: Tx<'_>, record: MeshNonce<'_>, now: i64) -> Result<bool> {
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
    prune_nonces(tx, now)?;
    anyhow::ensure!(
        nonce_count(tx, "all")? < MESH_NONCE_CAP,
        "mesh nonce store is full; refusing until entries expire"
    );
    anyhow::ensure!(
        nonce_count(tx, &format!("sender:{sender}"))? < MESH_NONCE_SENDER_CAP,
        "mesh nonce store is full for sender {sender}; refusing until entries expire"
    );
    if method == MESH_EXEC_NONCE_METHOD {
        anyhow::ensure!(
            nonce_count(tx, "exec")? < MESH_NONCE_EXEC_CAP,
            "mesh nonce store is full for mesh/exec; refusing until entries expire"
        );
    }
    let inserted = tx.insert_new(&SeenNonceRecord {
        nonce: nonce.to_owned(),
        method: method.to_owned(),
        sender: sender.to_owned(),
        expires_at,
    })?;
    if inserted {
        for scope in nonce_scopes(method, sender) {
            bump_nonce_count(tx, &scope, 1)?;
        }
    }
    Ok(inserted)
}

pub fn consumed_promotion_from(issuer: &str, nonce: &str) -> Result<bool> {
    Ok(Table::<SeenNonceRecord>::get(nonce)?
        .is_some_and(|s| s.method == MESH_PROMOTE_NONCE_METHOD && s.sender == issuer))
}

#[derive(Debug, Clone, Copy)]
pub struct NewPromotionGrant<'a> {
    pub issuer: &'a str,
    pub nonce: &'a str,
    pub issued_at: i64,
    pub expires_at: i64,
}

pub fn consume_promotion_grant(grant: NewPromotionGrant<'_>, now: i64) -> Result<()> {
    let NewPromotionGrant {
        issuer,
        nonce,
        issued_at,
        expires_at,
    } = grant;
    MeshSelf::writing(|tx| {
        let demoted_at = tx
            .get::<DemotionRecord, _>(&SELF_ROW)?
            .map(|d| d.demoted_at);
        if demoted_at.is_some_and(|d| issued_at <= d || now < d + (expires_at - issued_at)) {
            anyhow::bail!(
                "promotion to secure refused: the grant predates this member's last demotion or \
                 arrived within one grant lifetime of it"
            );
        }
        if !record_nonce_in(
            tx,
            MeshNonce {
                method: MESH_PROMOTE_NONCE_METHOD,
                sender: issuer,
                nonce,
                expires_at,
            },
            now,
        )? {
            return Err(contract::refusal::denied("mesh.promote", "already used").into());
        }
        tx.upsert(&MeshSelfRecord {
            secure: true,
            set_at: now,
            ..tx.get::<MeshSelfRecord, _>(&SELF_ROW)?
                .unwrap_or(MeshSelfRecord {
                    id: SELF_ROW,
                    secure: true,
                    mesh_id: None,
                    ca_previous_expires_at: None,
                    set_at: now,
                })
        })
    })
}

fn member_tier(tx: Tx<'_>) -> Result<secrets::MemberTier> {
    Ok(match tx.get::<MeshSelfRecord, _>(&SELF_ROW)? {
        None => secrets::MemberTier::Unjoined,
        Some(row) if row.secure => secrets::MemberTier::Secure,
        Some(_) => secrets::MemberTier::Insecure,
    })
}

inventory::submit! {
    secrets::MemberTierSource(member_tier)
}
