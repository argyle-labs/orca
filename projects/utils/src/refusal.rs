//! Authorization refusals. A caller never learns which role, grant, or
//! allowlist entry would have succeeded, nor its own role: outside dev mode the
//! returned text is a generic denial plus an opaque correlation id, and the
//! specifics go only to the `audit` tracing target under that same id.
//!
//! The generic text keeps "permission denied" so `probe_error` still classifies
//! it as permanent, distinct from transport errors.

/// Whether refusals carry detail: only when the persisted, admin-set daemon
/// mode is `DaemonMode::Dev`. Env vars and the build version never enable it.
pub fn is_dev() -> bool {
    persisted_dev()
}

#[cfg(feature = "state")]
fn persisted_dev() -> bool {
    mode_cache::is_dev_at(&crate::state::state_path())
}

#[cfg(not(feature = "state"))]
fn persisted_dev() -> bool {
    false
}

/// Drop the cached daemon mode so the next refusal re-reads it.
pub fn invalidate_mode_cache() {
    #[cfg(feature = "state")]
    mode_cache::invalidate();
}

/// The state file is re-parsed only when its path or identity (mtime, length,
/// inode) changes, since another process may switch modes within one mtime
/// tick, or after an in-process write invalidates it.
#[cfg(feature = "state")]
mod mode_cache {
    use std::path::{Path, PathBuf};
    use std::sync::Mutex;
    use std::time::SystemTime;

    #[derive(PartialEq)]
    struct Stamp {
        mtime: Option<SystemTime>,
        len: u64,
        inode: u64,
    }

    struct Entry {
        path: PathBuf,
        stamp: Option<Stamp>,
        dev: bool,
    }

    fn stamp(path: &Path) -> Option<Stamp> {
        #[cfg(unix)]
        use std::os::unix::fs::MetadataExt;
        let m = std::fs::metadata(path).ok()?;
        #[cfg(unix)]
        let inode = m.ino();
        #[cfg(not(unix))]
        let inode = 0;
        Some(Stamp {
            mtime: m.modified().ok(),
            len: m.len(),
            inode,
        })
    }

    static CACHE: Mutex<Option<Entry>> = Mutex::new(None);

    pub(super) fn invalidate() {
        *CACHE.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }

    pub(super) fn is_dev_at(path: &Path) -> bool {
        let stamp = stamp(path);
        let mut cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(e) = cache.as_ref()
            && e.path == path
            && e.stamp == stamp
        {
            return e.dev;
        }
        let dev = stamp.is_some()
            && crate::state::read_from(path)
                .ok()
                .flatten()
                .is_some_and(|s| matches!(s.mode, crate::state::DaemonMode::Dev));
        *cache = Some(Entry {
            path: path.to_path_buf(),
            stamp,
            dev,
        });
        dev
    }
}

/// Log `detail` to the audit target and return the caller-facing refusal for
/// `subject`.
pub fn deny(subject: &str, detail: &str) -> String {
    format!("{subject}: {}", reason(subject, detail))
}

/// [`deny`] without the `subject:` prefix, for error types that render the
/// subject themselves.
pub fn reason(subject: &str, detail: &str) -> String {
    render(is_dev(), subject, detail)
}

fn render(dev: bool, subject: &str, detail: &str) -> String {
    let id = crate::id::new();
    tracing::warn!(target: "audit", correlation_id = %id, subject, detail, "authorization refused");
    if dev {
        format!("permission denied: {detail} (ref {id})")
    } else {
        format!("permission denied (ref {id})")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(feature = "state")]
    fn write_mode(path: &std::path::Path, mode: crate::state::DaemonMode) {
        let state = crate::state::DaemonState {
            daemon_pid: 1,
            active_pid: 1,
            port: 1,
            mode,
            binary: String::new(),
            version: "9.9.9-dev+test".into(),
            started_at: crate::time::Timestamp::now(),
        };
        crate::state::write_to(path, &state).unwrap();
        invalidate_mode_cache();
    }

    #[cfg(feature = "state")]
    #[test]
    fn only_persisted_dev_mode_enables_detail() {
        let dir = tempfile::tempdir().unwrap();
        // SAFETY: nextest runs each test in its own process.
        unsafe {
            std::env::set_var("ORCA_HOME", dir.path());
            std::env::set_var("ORCA_DEV", "1");
        }
        invalidate_mode_cache();
        assert!(!is_dev(), "ORCA_DEV with no state must not enable detail");
        let path = crate::state::state_path();
        write_mode(&path, crate::state::DaemonMode::Daemon);
        assert!(!is_dev(), "non-Dev mode must not enable detail");
        write_mode(&path, crate::state::DaemonMode::Dev);
        assert!(is_dev(), "persisted DaemonMode::Dev enables detail");
        write_mode(&path, crate::state::DaemonMode::Parked);
        assert!(!is_dev());
        unsafe {
            std::env::remove_var("ORCA_DEV");
            std::env::remove_var("ORCA_HOME");
        }
    }

    #[cfg(feature = "state")]
    #[test]
    fn cache_notices_a_rewrite_within_one_mtime_tick() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.json");
        let tmp = dir.path().join("state.json.new");
        write_mode(&tmp, crate::state::DaemonMode::Daemon);
        write_mode(&path, crate::state::DaemonMode::Dev);
        let mtime = std::fs::metadata(&path).unwrap().modified().unwrap();
        assert!(mode_cache::is_dev_at(&path));
        std::fs::File::options()
            .write(true)
            .open(&tmp)
            .unwrap()
            .set_modified(mtime)
            .unwrap();
        std::fs::rename(&tmp, &path).unwrap();
        assert!(!mode_cache::is_dev_at(&path));
    }

    const DETAIL: &str = "requires role 'admin'; caller 'op' has 'user'";

    fn deny_with(dev: bool, detail: &str) -> String {
        format!("t: {}", render(dev, "t", detail))
    }

    #[test]
    fn production_text_is_generic_with_correlation_id() {
        let msg = deny_with(false, DETAIL);
        for leak in ["admin", "requires role", "op", "user"] {
            assert!(!msg.contains(leak), "{msg}");
        }
        let id = msg.rsplit("(ref ").next().unwrap().trim_end_matches(')');
        assert!(crate::id::is_valid(id), "{msg}");
        assert_eq!(
            crate::probe_error::classify(&msg),
            crate::probe_error::ProbeOutcome::Permanent
        );
    }

    #[test]
    fn dev_text_carries_detail() {
        let msg = deny_with(true, DETAIL);
        assert!(msg.contains(DETAIL) && msg.contains("(ref "), "{msg}");
    }

    #[derive(Clone, Default)]
    struct Sink(std::sync::Arc<std::sync::Mutex<Vec<u8>>>);

    impl std::io::Write for Sink {
        fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(b);
            Ok(b.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn audit_log_gets_detail_and_correlation_id() {
        let sink = Sink::default();
        let writer = sink.clone();
        let subscriber = tracing_subscriber::fmt()
            .with_writer(move || writer.clone())
            .with_ansi(false)
            .finish();
        let msg = tracing::subscriber::with_default(subscriber, || render(false, "t", DETAIL));
        let log = String::from_utf8(sink.0.lock().unwrap().clone()).unwrap();
        let id = msg.rsplit("(ref ").next().unwrap().trim_end_matches(')');
        assert!(log.contains("audit") && log.contains(id), "{log}");
        assert!(log.contains("requires role 'admin'"), "{log}");
    }
}
