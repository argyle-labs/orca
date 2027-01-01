use crate::host_addressing::{self, Routes};
use anyhow::Result;
use rusqlite::{Connection, OptionalExtension};

pub mod neighbours;
pub mod peerdb;
pub mod reenroll;
pub mod registry;
pub mod revocation;
pub mod row_seal;
pub use neighbours::*;
pub use peerdb::*;
pub use reenroll::*;
pub use registry::*;
pub use revocation::*;

static ROSTER_GENERATION: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

pub fn roster_generation() -> u64 {
    ROSTER_GENERATION.load(std::sync::atomic::Ordering::Acquire)
}

pub fn roster_written() {
    ROSTER_GENERATION.fetch_add(1, std::sync::atomic::Ordering::AcqRel);
    crate::replicate::announce("mesh_peers");
}

pub(crate) fn watch_roster_writes(conn: &mut Connection) {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    let touched = Arc::new(AtomicBool::new(false));
    let on_write = Arc::clone(&touched);
    let on_commit = Arc::clone(&touched);
    let watched = conn
        .update_hook(Some(move |_, _: &str, table: &str, _| {
            if table == "mesh_peers" {
                on_write.store(true, Ordering::Release);
            }
        }))
        .and_then(|()| {
            conn.commit_hook(Some(move || {
                if on_commit.swap(false, Ordering::AcqRel) {
                    roster_written();
                }
                false
            }))
        })
        .and_then(|()| conn.rollback_hook(Some(move || touched.store(false, Ordering::Release))));
    if let Err(e) = watched {
        tracing::warn!("mesh roster write watch not installed: {e}");
    }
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

pub fn get_secure(conn: &Connection) -> Result<bool> {
    let row = conn
        .query_row("SELECT secure FROM mesh_self WHERE id = 1", [], |r| {
            r.get::<_, bool>(0)
        })
        .optional()?;
    Ok(row.unwrap_or(false))
}

pub fn tier_in(tx: crate::table::Tx<'_>) -> Result<Option<bool>> {
    Ok(tx
        .0
        .query_row("SELECT secure FROM mesh_self WHERE id = 1", [], |r| {
            r.get::<_, i64>(0)
        })
        .optional()?
        .map(|secure| secure == 1))
}

pub fn peer_ids_in(tx: crate::table::Tx<'_>) -> Result<Vec<String>> {
    let mut stmt = tx.0.prepare("SELECT peer_id FROM mesh_peers")?;
    let ids = stmt.query_map([], |r| r.get(0))?;
    Ok(ids.collect::<rusqlite::Result<Vec<String>>>()?)
}

pub fn list_peer_summaries(conn: &Connection) -> Result<Vec<PeerSummary>> {
    let mut stmt = conn.prepare(
        "SELECT p.peer_id, p.peer_hostname, p.peer_port,
                p.last_seen_at, p.departed_at, p.pubkey_fp
         FROM mesh_peers p
         ORDER BY p.last_seen_at DESC",
    )?;
    let mut rows = stmt
        .query_map([], |r| {
            let departed_at: Option<i64> = r.get(4)?;
            let status = if departed_at.is_some() {
                "departed"
            } else {
                "active"
            }
            .to_owned();
            Ok(PeerSummary {
                peer_id: r.get::<_, String>(0)?,
                hostname: r.get::<_, String>(1)?,
                addr: String::new(),
                port: u16::try_from(r.get::<_, i64>(2)?).unwrap_or_default(),
                last_seen_at: r.get::<_, i64>(3)?,
                status,
                routes: Routes::new(),
                pubkey_fp: r.get::<_, Option<String>>(5)?,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for peer in &mut rows {
        peer.routes = host_addressing::list_peer_addresses(conn, &peer.peer_id)?;
        peer.addr = peer
            .routes
            .primary()
            .map(|r| r.value.clone())
            .unwrap_or_default();
    }
    Ok(rows)
}
