use crate::pool::{self, DbTarget};
use anyhow::{Context, Result};
use rusqlite::Connection;
use rusqlite::backup::{Backup, StepResult};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

pub(crate) const BACKUP_BUSY_DEADLINE: Duration = Duration::from_secs(3);

const BACKUP_BUSY_RETRY: Duration = Duration::from_millis(25);

const SIDECAR_SUFFIXES: [&str; 3] = ["-wal", "-shm", "-journal"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DbFile {
    Live,
    Key,
    Sidecar,
    Other,
}

#[derive(Debug, Clone, Copy, thiserror::Error)]
pub enum SnapshotError {
    #[error("database stayed locked for {0:?} during backup")]
    Busy(Duration),
}

fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut name = OsString::from(path.as_os_str());
    name.push(suffix);
    PathBuf::from(name)
}

fn live_target() -> Result<DbTarget> {
    crate::default_target(utils::env::var(utils::home::ENV_ORCA_DB_PATH))
}

pub fn classify(path: &Path) -> Result<DbFile> {
    let target = live_target().context("resolve the live database to classify a backup path")?;
    let live = crate::canonicalize_existing_prefix(target.path());
    let path = crate::canonicalize_existing_prefix(path);
    if path == live {
        return Ok(DbFile::Live);
    }
    if matches!(target, DbTarget::Encrypted(_)) && path == crate::db_key_path(&live) {
        return Ok(DbFile::Key);
    }
    if SIDECAR_SUFFIXES
        .iter()
        .any(|suffix| path == with_suffix(&live, suffix))
    {
        return Ok(DbFile::Sidecar);
    }
    Ok(DbFile::Other)
}

pub(crate) fn copy_pages(from: &Connection, to: &mut Connection, deadline: Duration) -> Result<()> {
    from.busy_timeout(Duration::ZERO)?;
    to.busy_timeout(Duration::ZERO)?;
    let copied = step_pages(from, to, deadline);
    from.busy_timeout(crate::BUSY_TIMEOUT)?;
    to.busy_timeout(crate::BUSY_TIMEOUT)?;
    copied
}

fn step_pages(from: &Connection, to: &mut Connection, deadline: Duration) -> Result<()> {
    let backup = Backup::new(from, to)?;
    let started = Instant::now();
    loop {
        let step = backup.step(-1).context("sqlite backup")?;
        if step == StepResult::Done {
            return Ok(());
        }
        anyhow::ensure!(
            step == StepResult::Busy || step == StepResult::Locked,
            "sqlite backup stopped at {step:?}"
        );
        if started.elapsed() >= deadline {
            return Err(SnapshotError::Busy(deadline).into());
        }
        std::thread::park_timeout(BACKUP_BUSY_RETRY);
    }
}

pub fn snapshot_live(dest: &Path) -> Result<()> {
    let target = live_target()?;
    let live = pool::checkout(&target)?;
    let mut copy = target.connect_peer(dest)?;
    copy_pages(&live, &mut copy, BACKUP_BUSY_DEADLINE)
        .with_context(|| format!("snapshot {} -> {}", target.path().display(), dest.display()))
}

pub fn restore_live(from: &Path) -> Result<()> {
    let target = live_target()?;
    let _restore_lock = lock_restore(target.path())?;
    let staged = with_suffix(target.path(), &format!(".restore-{}", utils::id::new()));
    std::fs::copy(from, &staged)
        .with_context(|| format!("stage restore {} -> {}", from.display(), staged.display()))?;
    pool::evict(&target);
    let restored = restore_from_staged(&target, &staged, &crate::db_key_path(from));
    pool::evict(&target);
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
        .with_context(|| format!("restore {} -> {}", from.display(), target.path().display()))?;
    crate::reset_schema_init_cache();
    drop(pool::checkout(&target)?);
    Ok(())
}

fn open_restore_lock(live: &Path) -> Result<(std::fs::File, PathBuf)> {
    let lock_path = with_suffix(live, ".restore.lock");
    let lock = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&lock_path)
        .with_context(|| format!("open {}", lock_path.display()))?;
    Ok((lock, lock_path))
}

fn lock_restore(live: &Path) -> Result<std::fs::File> {
    let (lock, lock_path) = open_restore_lock(live)?;
    lock.lock()
        .with_context(|| format!("lock {}", lock_path.display()))?;
    Ok(lock)
}

pub(crate) fn try_lock_restore(live: &Path) -> Result<Option<std::fs::File>> {
    let (lock, lock_path) = open_restore_lock(live)?;
    match lock.try_lock() {
        Ok(()) => Ok(Some(lock)),
        Err(std::fs::TryLockError::WouldBlock) => Ok(None),
        Err(std::fs::TryLockError::Error(e)) => {
            Err(e).with_context(|| format!("lock {}", lock_path.display()))
        }
    }
}

fn restore_from_staged(target: &DbTarget, staged: &Path, payload_key: &Path) -> Result<()> {
    match target {
        DbTarget::Encrypted(live) => restore_encrypted(live, staged, payload_key),
        DbTarget::Plain(live) => {
            let mut dest = Connection::open(live)?;
            dest.busy_timeout(crate::BUSY_TIMEOUT)?;
            copy_pages(&Connection::open(staged)?, &mut dest, BACKUP_BUSY_DEADLINE)
        }
    }
}

fn restore_encrypted(live: &Path, staged: &Path, payload_key: &Path) -> Result<()> {
    let live_key = crate::db_key_path(live);
    let mut dest = crate::connect_keyed(live, &live_key, crate::legacy_key_path().as_deref())?;
    let Some(restored_key) = crate::read_key_file(payload_key)? else {
        let source = crate::connect_keyed(staged, &live_key, None)?;
        return copy_pages(&source, &mut dest, BACKUP_BUSY_DEADLINE);
    };
    let source = crate::connect_keyed(staged, payload_key, None)?;
    if crate::read_key_file(&live_key)?.as_deref() != Some(restored_key.as_str()) {
        crate::stage_pending_key(&live_key, &restored_key)?;
        rekey(&dest, &restored_key)?;
        crate::promote_pending_key(&live_key, &restored_key)?;
    }
    copy_pages(&source, &mut dest, BACKUP_BUSY_DEADLINE)
}

fn rekey(conn: &Connection, key_hex: &str) -> Result<()> {
    conn.execute_batch(&format!("PRAGMA rekey = \"x'{key_hex}'\";"))
        .context("rekey the live database to the restored key")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn count_rows(conn: &Connection) -> i64 {
        conn.query_row("SELECT COUNT(*) FROM snap_kv", [], |r| r.get(0))
            .expect("count")
    }

    fn seed(live: &Path) {
        crate::open_default()
            .expect("open")
            .execute_batch(
                "CREATE TABLE snap_kv (k TEXT PRIMARY KEY); INSERT INTO snap_kv VALUES ('a');",
            )
            .expect("seed");
        assert_eq!(classify(live).expect("classify"), DbFile::Live);
    }

    #[test]
    fn snapshot_then_restore_round_trips() {
        let dir = tempfile::tempdir().expect("tempdir");
        let live = dir.path().join("live.db");
        let saved = dir.path().join("saved.db");
        crate::with_thread_db_path(&live, || {
            seed(&live);
            assert_eq!(
                classify(&with_suffix(&live, "-journal")).expect("classify"),
                DbFile::Sidecar
            );
            assert_eq!(classify(&saved).expect("classify"), DbFile::Other);

            snapshot_live(&saved).expect("snapshot");
            let conn = crate::open_default().expect("open");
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

    #[test]
    fn restoring_a_snapshot_taken_under_another_key_adopts_that_key() {
        let payload_dir = tempfile::tempdir().expect("tempdir");
        let payload = payload_dir.path().join("orca.db");
        let payload_key = crate::db_key_path(&payload);
        crate::connect_keyed(&payload, &payload_key, None)
            .expect("payload")
            .execute_batch(
                "CREATE TABLE snap_kv (k TEXT PRIMARY KEY); INSERT INTO snap_kv VALUES ('a');",
            )
            .expect("seed payload");

        let target = live_target().expect("live target");
        assert!(matches!(target, DbTarget::Encrypted(_)), "{target:?}");
        let live_key = crate::db_key_path(target.path());
        drop(crate::open_default().expect("open live"));
        assert_eq!(classify(&live_key).expect("classify"), DbFile::Key);
        assert_ne!(
            std::fs::read(&live_key).expect("live key"),
            std::fs::read(&payload_key).expect("payload key")
        );

        restore_live(&payload).expect("restore");
        assert_eq!(
            std::fs::read(&live_key).expect("live key"),
            std::fs::read(&payload_key).expect("payload key")
        );
        assert_eq!(count_rows(&crate::open_default().expect("reopen")), 1);
    }

    #[test]
    fn a_crash_between_rekey_and_key_promotion_recovers_with_the_pending_key() {
        let dir = tempfile::tempdir().expect("tempdir");
        let live = dir.path().join("orca.db");
        let live_key = crate::db_key_path(&live);
        let conn = crate::connect_keyed(&live, &live_key, None).expect("open");
        conn.execute_batch(
            "CREATE TABLE snap_kv (k TEXT PRIMARY KEY); INSERT INTO snap_kv VALUES ('a');",
        )
        .expect("seed");
        let restored_key = "ab".repeat(32);
        crate::stage_pending_key(&live_key, &restored_key).expect("stage");
        rekey(&conn, &restored_key).expect("rekey");
        drop(conn);

        let reopened = crate::connect_keyed(&live, &live_key, None).expect("recover");
        assert_eq!(count_rows(&reopened), 1);
        assert_eq!(
            crate::read_key_file(&live_key).expect("key"),
            Some(restored_key)
        );
        assert!(!crate::pending_key_path(&live_key).exists());
    }

    #[test]
    fn a_stalled_recovery_never_promotes_a_key_superseded_by_a_later_restore() {
        let dir = tempfile::tempdir().expect("tempdir");
        let live = dir.path().join("orca.db");
        let live_key = crate::db_key_path(&live);
        let conn = crate::connect_keyed(&live, &live_key, None).expect("open");
        conn.execute_batch(
            "CREATE TABLE snap_kv (k TEXT PRIMARY KEY); INSERT INTO snap_kv VALUES ('a');",
        )
        .expect("seed");
        let first_key = "ab".repeat(32);
        crate::stage_pending_key(&live_key, &first_key).expect("stage first");
        rekey(&conn, &first_key).expect("rekey first");
        drop(conn);
        let verified = crate::connect_with_key(&live, &first_key).expect("verify first");

        let second_key = "cd".repeat(32);
        crate::stage_pending_key(&live_key, &second_key).expect("stage second");
        rekey(&verified, &second_key).expect("rekey second");
        drop(verified);
        crate::promote_pending_key(&live_key, &second_key).expect("promote second");

        let rejected = anyhow::anyhow!("rejected");
        let recovered = crate::promote_until_confirmed(&live, &live_key, first_key, rejected)
            .expect("stalled promote");
        assert_eq!(count_rows(&recovered), 1);
        assert_eq!(
            crate::read_key_file(&live_key).expect("key"),
            Some(second_key)
        );
        drop(recovered);
        assert_eq!(
            count_rows(&crate::connect_keyed(&live, &live_key, None).expect("reopen")),
            1
        );
    }

    #[test]
    fn a_backup_blocked_by_a_writer_fails_with_a_bounded_busy_error() {
        let dir = tempfile::tempdir().expect("tempdir");
        let live = dir.path().join("live.db");
        crate::with_thread_db_path(&live, || seed(&live));
        let writer = Connection::open(&live).expect("writer");
        writer
            .execute_batch("BEGIN EXCLUSIVE; INSERT INTO snap_kv VALUES ('held');")
            .expect("hold lock");
        let source = Connection::open(&live).expect("source");
        let mut dest = Connection::open(dir.path().join("copy.db")).expect("dest");
        let deadline = Duration::from_millis(200);
        let started = Instant::now();
        let err = copy_pages(&source, &mut dest, deadline).expect_err("blocked");
        assert!(started.elapsed() < deadline * 10, "{:?}", started.elapsed());
        assert!(
            matches!(
                err.downcast_ref::<SnapshotError>(),
                Some(SnapshotError::Busy(_))
            ),
            "{err:#}"
        );
        writer.execute_batch("ROLLBACK;").expect("release");
    }
}
