use std::path::PathBuf;

use utils::sync::RwLockExt;

use super::discovery::DiscoveryRecord;
use super::peers::PeerRecord;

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
    answers_for: Option<PathBuf>,
    scan: LegacyIdScan,
}

static LEGACY_ID_SCAN: std::sync::LazyLock<std::sync::RwLock<Option<LegacyIdScanCache>>> =
    std::sync::LazyLock::new(std::sync::RwLock::default);

fn current_database() -> Option<PathBuf> {
    db::default_db_path()
        .ok()
        .and_then(|p| std::fs::canonicalize(p).ok())
}

pub fn rescan_legacy_ids() {
    let scan = match list_legacy_id_rows() {
        Ok(rows) => LegacyIdScan::Ready(rows),
        Err(e) => {
            tracing::warn!(error = %format!("{e:#}"), "mesh: scanning for non-UUIDv7 ids failed");
            LegacyIdScan::Unreadable
        }
    };
    *LEGACY_ID_SCAN.write_now() = Some(LegacyIdScanCache {
        answers_for: current_database(),
        scan,
    });
}

#[must_use]
pub fn cached_legacy_id_scan() -> LegacyIdScan {
    let Some(db) = current_database() else {
        return LegacyIdScan::Pending;
    };
    LEGACY_ID_SCAN
        .read_now()
        .as_ref()
        .filter(|cache| cache.answers_for.as_ref() == Some(&db))
        .map_or(LegacyIdScan::Pending, |cache| cache.scan.clone())
}

fn is_legacy(id: &str) -> bool {
    utils::id::is_valid(id) && !utils::id::is_uuidv7(id)
}

pub fn list_legacy_id_rows() -> anyhow::Result<Vec<LegacyIdRow>> {
    let (mut peers, mut discovery) = db::table::reading(|tx| {
        Ok((
            tx.matching::<PeerRecord>(&[])?,
            tx.matching::<DiscoveryRecord>(&[])?,
        ))
    })?;
    peers.sort_by(|a, b| a.peer_id.cmp(&b.peer_id));
    discovery.sort_by(|a, b| a.peer_id.cmp(&b.peer_id));
    let mut legacy: Vec<LegacyIdRow> = peers
        .into_iter()
        .filter(|p| is_legacy(&p.peer_id))
        .map(|p| LegacyIdRow {
            table: "mesh_peers",
            id: p.peer_id,
            hostname: p.peer_hostname,
            departed_at: p.departed_at,
            last_seen_at: p.last_seen_at,
        })
        .collect();
    legacy.extend(discovery.into_iter().filter_map(|d| {
        let id = d.peer_id.filter(|id| is_legacy(id))?;
        Some(LegacyIdRow {
            table: "mesh_discovery",
            id,
            hostname: d.hostname,
            departed_at: None,
            last_seen_at: d.last_seen_at,
        })
    }));
    Ok(legacy)
}
