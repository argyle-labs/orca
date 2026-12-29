use crate::pool::{self, DbTarget};
use anyhow::{Context, Result};
use rusqlite::backup::Backup;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::time::Duration;

const PAGES_PER_STEP: std::ffi::c_int = 256;

const SIDECAR_SUFFIXES: [&str; 3] = ["-wal", "-shm", "-journal"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DbFile {
    Live,
    Sidecar,
    Other,
}

fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut name = OsString::from(path.as_os_str());
    name.push(suffix);
    PathBuf::from(name)
}

fn same_location(a: &Path, b: &Path) -> bool {
    a == b
        || matches!(
            (a.canonicalize(), b.canonicalize()),
            (Ok(x), Ok(y)) if x == y
        )
}

fn live_target() -> Result<DbTarget> {
    crate::default_target(utils::env::var("ORCA_DB_PATH"))
}

#[must_use]
pub fn classify(path: &Path) -> DbFile {
    let Ok(target) = live_target() else {
        return DbFile::Other;
    };
    let live = target.path();
    if same_location(path, live) {
        return DbFile::Live;
    }
    if SIDECAR_SUFFIXES
        .iter()
        .any(|suffix| path == with_suffix(live, suffix))
    {
        return DbFile::Sidecar;
    }
    DbFile::Other
}

fn copy_pages(from: &rusqlite::Connection, to: &mut rusqlite::Connection) -> Result<()> {
    Backup::new(from, to)?
        .run_to_completion(PAGES_PER_STEP, Duration::ZERO, None)
        .context("sqlite backup")
}

pub fn snapshot_live(dest: &Path) -> Result<()> {
    let target = live_target()?;
    let live = pool::checkout(&target)?;
    let mut copy = target.connect_peer(dest)?;
    copy_pages(&live, &mut copy)
        .with_context(|| format!("snapshot {} -> {}", target.path().display(), dest.display()))
}

pub fn restore_live(from: &Path) -> Result<()> {
    let target = live_target()?;
    let staged = with_suffix(target.path(), &format!(".restore-{}", utils::id::new()));
    std::fs::copy(from, &staged)
        .with_context(|| format!("stage restore {} -> {}", from.display(), staged.display()))?;
    let restored = restore_from_staged(&target, &staged);
    for leftover in std::iter::once(staged.clone()).chain(
        SIDECAR_SUFFIXES
            .iter()
            .map(|suffix| with_suffix(&staged, suffix)),
    ) {
        if let Err(e) = std::fs::remove_file(&leftover)
            && e.kind() != std::io::ErrorKind::NotFound
        {
            tracing::warn!(
                "could not remove staged restore {}: {e}",
                leftover.display()
            );
        }
    }
    restored
}

fn restore_from_staged(target: &DbTarget, staged: &Path) -> Result<()> {
    let source = target.connect_peer(staged)?;
    let mut live = pool::checkout(target)?;
    copy_pages(&source, &mut live).with_context(|| {
        format!(
            "restore {} -> {}",
            staged.display(),
            target.path().display()
        )
    })?;
    crate::reset_schema_init_cache();
    crate::ensure_schema_once(&live, target.path())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn count_rows(conn: &rusqlite::Connection) -> i64 {
        conn.query_row("SELECT COUNT(*) FROM snap_kv", [], |r| r.get(0))
            .expect("count")
    }

    #[test]
    fn snapshot_then_restore_round_trips_through_wal() {
        let dir = tempfile::tempdir().expect("tempdir");
        let live = dir.path().join("live.db");
        let saved = dir.path().join("saved.db");
        crate::with_thread_db_path(&live, || {
            let conn = crate::open_default().expect("open");
            conn.execute_batch(
                "CREATE TABLE snap_kv (k TEXT PRIMARY KEY); INSERT INTO snap_kv VALUES ('a');",
            )
            .expect("seed");
            assert!(with_suffix(&live, "-wal").exists(), "live db runs in WAL");
            assert_eq!(classify(&live), DbFile::Live);
            assert_eq!(classify(&with_suffix(&live, "-wal")), DbFile::Sidecar);
            assert_eq!(classify(&saved), DbFile::Other);

            snapshot_live(&saved).expect("snapshot");
            conn.execute("INSERT INTO snap_kv VALUES ('b')", [])
                .expect("write after snapshot");
            assert_eq!(count_rows(&conn), 2);
            drop(conn);

            restore_live(&saved).expect("restore");
            assert_eq!(count_rows(&crate::open_default().expect("reopen")), 1);
        });
        let leftovers: Vec<_> = std::fs::read_dir(dir.path())
            .expect("list")
            .filter_map(Result::ok)
            .filter(|e| e.file_name().to_string_lossy().contains(".restore-"))
            .collect();
        assert!(leftovers.is_empty(), "{leftovers:?}");
    }
}
