use rusqlite::Connection;

pub mod row_seal;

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
