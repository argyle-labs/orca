use anyhow::Result;
use rusqlite::{Connection, OptionalExtension};

pub mod neighbours;
pub mod peerdb;
pub mod registry;
pub use neighbours::*;
pub use peerdb::*;
pub use registry::*;

static ROSTER_GENERATION: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

pub fn roster_generation() -> u64 {
    ROSTER_GENERATION.load(std::sync::atomic::Ordering::Acquire)
}

pub fn roster_written() {
    ROSTER_GENERATION.fetch_add(1, std::sync::atomic::Ordering::AcqRel);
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

pub fn get_secure(conn: &Connection) -> Result<bool> {
    let row = conn
        .query_row("SELECT secure FROM mesh_self WHERE id = 1", [], |r| {
            r.get::<_, bool>(0)
        })
        .optional()?;
    Ok(row.unwrap_or(false))
}
