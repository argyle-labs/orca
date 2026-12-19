//! Authorization refusals. A caller never learns which role, grant, or
//! allowlist entry would have succeeded, nor its own role: unless this is a
//! development build and an admin has turned on refusal detail, the returned
//! text is a generic denial plus an opaque correlation id, and the specifics
//! go only to the `audit` tracing target under that same id.
//!
//! The generic text keeps "permission denied" so `probe_error` still classifies
//! it as permanent, distinct from transport errors.

/// Whether refusals carry detail: only in a development build, and only when
/// the admin-set `refusal_detail` flag file reads `on`. The build profile is
/// compiled into the binary, so daemon mode and env vars cannot fake it.
#[must_use]
pub fn detail_enabled() -> bool {
    development_build() && persisted_detail()
}

/// Debug-profile builds only: a release-mode local dev override or tarball
/// build is production.
#[must_use]
pub const fn development_build() -> bool {
    cfg!(debug_assertions)
}

#[cfg(feature = "state")]
fn persisted_detail() -> bool {
    flag_cache::enabled_at(&detail_flag_path())
}

#[cfg(not(feature = "state"))]
fn persisted_detail() -> bool {
    false
}

#[cfg(feature = "state")]
#[must_use]
pub fn detail_flag_path() -> std::path::PathBuf {
    crate::state::state_path().with_file_name("refusal_detail")
}

/// Persist the refusal-detail flag. Callers must gate this on admin.
#[cfg(feature = "state")]
pub fn set_detail(enabled: bool) -> anyhow::Result<()> {
    let body: &[u8] = if enabled { b"on\n" } else { b"off\n" };
    crate::atomic::write_mkdir(&detail_flag_path(), body)?;
    flag_cache::invalidate();
    Ok(())
}

/// The flag file is re-read only when its path or identity (mtime, length,
/// inode) changes, since another process may rewrite it within one mtime
/// tick, or after an in-process write invalidates it.
#[cfg(feature = "state")]
mod flag_cache {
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
        enabled: bool,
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
        *CACHE
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
    }

    pub(super) fn enabled_at(path: &Path) -> bool {
        let stamp = stamp(path);
        let mut cache = CACHE
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(e) = cache.as_ref()
            && e.path == path
            && e.stamp == stamp
        {
            return e.enabled;
        }
        let enabled =
            stamp.is_some() && std::fs::read_to_string(path).is_ok_and(|s| s.trim() == "on");
        *cache = Some(Entry {
            path: path.to_path_buf(),
            stamp,
            enabled,
        });
        enabled
    }
}

/// Log `detail` to the audit target and return the caller-facing refusal for
/// `subject`.
#[must_use]
pub fn deny(subject: &str, detail: &str) -> String {
    format!("{subject}: {}", reason(subject, detail))
}

/// [`deny`] without the `subject:` prefix, for error types that render the
/// subject themselves.
#[must_use]
pub fn reason(subject: &str, detail: &str) -> String {
    render(detail_enabled(), subject, detail)
}

fn render(detailed: bool, subject: &str, detail: &str) -> String {
    // Random rather than time-ordered, so the id leaks nothing of the server clock.
    let id = uuid::Uuid::new_v4().to_string();
    tracing::warn!(target: "audit", correlation_id = %id, subject, detail, "authorization refused");
    if detailed {
        format!("permission denied: {detail} (ref {id})")
    } else {
        format!("permission denied (ref {id})")
    }
}

/// Caller-facing text for a server fault on an unauthenticated path: a fixed
/// message and a correlation id, with `detail` sent only to the audit target.
pub fn internal_error(subject: &str, detail: &str) -> String {
    let id = uuid::Uuid::new_v4().to_string();
    tracing::error!(target: "audit", correlation_id = %id, subject, detail, "internal error");
    format!("internal error (ref {id})")
}

/// Audit records carry refusal detail, so only an admin may read them. A
/// journal or syslog prefix before the JSON record is tolerated.
#[must_use]
pub fn is_audit_record(line: &str) -> bool {
    #[derive(serde::Deserialize)]
    struct Target<'a> {
        #[serde(borrow)]
        target: Option<std::borrow::Cow<'a, str>>,
    }
    let Some(json) = line.find('{').map(|start| &line[start..]) else {
        return false;
    };
    json.contains("audit")
        && serde_json::from_str::<Target<'_>>(json)
            .is_ok_and(|t| t.target.as_deref() == Some("audit"))
}

/// `logs` with every audit record removed.
#[must_use]
pub fn without_audit_records(logs: &str) -> String {
    logs.split_inclusive('\n')
        .filter(|line| !is_audit_record(line))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(feature = "state")]
    #[test]
    fn only_the_admin_flag_in_a_development_build_enables_detail() {
        let dir = tempfile::tempdir().unwrap();
        // SAFETY: nextest runs each test in its own process.
        unsafe {
            std::env::set_var("ORCA_HOME", dir.path());
            std::env::set_var("ORCA_DEV", "1");
        }
        flag_cache::invalidate();
        assert!(!detail_enabled(), "no flag must mean no detail");
        std::fs::create_dir_all(detail_flag_path().parent().unwrap()).unwrap();
        std::fs::write(detail_flag_path(), "yes").unwrap();
        assert!(!detail_enabled(), "unparseable flag must mean off");
        set_detail(true).unwrap();
        assert_eq!(detail_enabled(), development_build());
        assert_eq!(reason("t", DETAIL).contains(DETAIL), development_build());
        set_detail(false).unwrap();
        assert!(!detail_enabled());
        unsafe {
            std::env::remove_var("ORCA_DEV");
            std::env::remove_var("ORCA_HOME");
        }
    }

    #[test]
    fn a_release_profile_build_is_production_whatever_its_version() {
        crate::build_info::set_version("9.9.9-dev+test");
        assert_eq!(development_build(), cfg!(debug_assertions));
    }

    #[cfg(feature = "state")]
    #[test]
    fn cache_notices_a_rewrite_within_one_mtime_tick() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("refusal_detail");
        let tmp = dir.path().join("refusal_detail.new");
        std::fs::write(&tmp, "off\n").unwrap();
        std::fs::write(&path, "on\n").unwrap();
        let mtime = std::fs::metadata(&path).unwrap().modified().unwrap();
        assert!(flag_cache::enabled_at(&path));
        std::fs::File::options()
            .write(true)
            .open(&tmp)
            .unwrap()
            .set_modified(mtime)
            .unwrap();
        std::fs::rename(&tmp, &path).unwrap();
        assert!(!flag_cache::enabled_at(&path));
    }

    #[test]
    fn audit_records_are_recognized_by_target_behind_any_prefix() {
        let record =
            r#"{"level":"WARN","target":"audit","fields":{"detail":"requires role 'admin'"}}"#;
        assert!(is_audit_record(record));
        assert!(is_audit_record(&format!("Dec 03 host orca[1]: {record}")));
        assert!(!is_audit_record(
            r#"{"level":"INFO","target":"system","fields":{"message":"audit done"}}"#
        ));
        assert!(!is_audit_record("plain audit text"));
        let logs = format!("a\n{record}\nb\n");
        assert_eq!(without_audit_records(&logs), "a\nb\n");
        assert_eq!(without_audit_records("no newline"), "no newline");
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
        assert_eq!(
            uuid::Uuid::parse_str(id).map(|u| u.get_version_num()).ok(),
            Some(4),
            "{msg}"
        );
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
    fn internal_error_hides_the_detail() {
        let text = internal_error("auth.invite.redeem", "db: disk I/O error at /secret/path");
        assert!(text.starts_with("internal error (ref "), "{text}");
        assert!(
            !text.contains("disk") && !text.contains("/secret"),
            "{text}"
        );
    }

    #[test]
    fn audit_log_gets_detail_and_correlation_id() {
        let sink = Sink::default();
        let writer = sink.clone();
        let subscriber = tracing_subscriber::fmt()
            .with_writer(move || writer.clone())
            .with_ansi(false)
            .finish();
        let msg = tracing::subscriber::with_default(subscriber, || {
            // Another test thread may have cached this callsite as uninterested.
            tracing::callsite::rebuild_interest_cache();
            render(false, "t", DETAIL)
        });
        let log = String::from_utf8(sink.0.lock().unwrap().clone()).unwrap();
        let id = msg.rsplit("(ref ").next().unwrap().trim_end_matches(')');
        assert!(log.contains("audit") && log.contains(id), "{log}");
        assert!(log.contains("requires role 'admin'"), "{log}");
    }
}
