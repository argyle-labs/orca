#[must_use]
pub fn detail_enabled() -> bool {
    detail_enabled_at(&detail_flag_path())
}

#[must_use]
pub const fn development_build() -> bool {
    cfg!(debug_assertions)
}

fn detail_enabled_at(flag: &std::path::Path) -> bool {
    development_build() && flag_cache::enabled_at(flag)
}

#[must_use]
pub fn detail_flag_path() -> std::path::PathBuf {
    utils::state::state_path().with_file_name("refusal_detail")
}

pub fn set_detail(enabled: bool) -> anyhow::Result<()> {
    set_detail_at(&detail_flag_path(), enabled)
}

fn set_detail_at(flag: &std::path::Path, enabled: bool) -> anyhow::Result<()> {
    let body: &[u8] = if enabled { b"on\n" } else { b"off\n" };
    utils::atomic::write_mkdir(flag, body)?;
    flag_cache::invalidate();
    Ok(())
}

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

#[must_use]
pub fn deny(subject: &str, detail: &str) -> String {
    format!("{subject}: {}", reason(subject, detail))
}

#[must_use]
pub fn reason(subject: &str, detail: &str) -> String {
    render(detail_enabled(), subject, detail)
}

type RefusalThrottle = std::sync::Mutex<utils::time::RepeatThrottle<(String, String)>>;

const REFUSAL_WINDOW: std::time::Duration = std::time::Duration::from_mins(1);

static REFUSALS: std::sync::LazyLock<RefusalThrottle> = std::sync::LazyLock::new(|| {
    std::sync::Mutex::new(utils::time::RepeatThrottle::new(REFUSAL_WINDOW))
});

fn render(detailed: bool, subject: &str, detail: &str) -> String {
    render_into(
        &REFUSALS,
        std::time::Instant::now(),
        detailed,
        subject,
        detail,
    )
}

fn render_into(
    throttle: &RefusalThrottle,
    now: std::time::Instant,
    detailed: bool,
    subject: &str,
    detail: &str,
) -> String {
    let id = utils::id::new();
    let admitted = throttle
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .admit((subject.to_owned(), detail.to_owned()), 1, now);
    match admitted {
        Some(count) => {
            tracing::warn!(target: "audit", correlation_id = %id, subject, detail, count, "authorization refused");
        }
        None => {
            tracing::debug!(correlation_id = %id, subject, detail, "authorization refused (repeat)");
        }
    }
    if detailed {
        format!("permission denied: {detail} (ref {id})")
    } else {
        format!("permission denied (ref {id})")
    }
}

pub fn internal_error(subject: &str, detail: &str) -> String {
    let id = utils::id::new();
    tracing::error!(target: "audit", correlation_id = %id, subject, detail, "internal error");
    format!("internal error (ref {id})")
}

#[must_use]
pub fn is_audit_record(line: &str) -> bool {
    #[derive::orca_struct(deserialize_only, no_schema, verbatim, no_clone, no_debug)]
    struct Target<'a> {
        #[serde(borrow)]
        target: Option<std::borrow::Cow<'a, str>>,
    }
    let Some(json) = line.find('{').and_then(|start| line.get(start..)) else {
        return false;
    };
    json.contains("audit")
        && serde_json::from_str::<Target<'_>>(json)
            .is_ok_and(|t| t.target.as_deref() == Some("audit"))
}

#[must_use]
pub fn without_audit_records(logs: &str) -> String {
    logs.split_inclusive('\n')
        .filter(|line| !is_audit_record(line))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_admin_flag_in_a_development_build_enables_detail() {
        let dir = tempfile::tempdir().unwrap();
        let flag = dir.path().join("refusal_detail");
        flag_cache::invalidate();
        assert!(!detail_enabled_at(&flag), "no flag must mean no detail");
        std::fs::write(&flag, "yes").unwrap();
        assert!(!detail_enabled_at(&flag), "unparseable flag must mean off");
        set_detail_at(&flag, true).unwrap();
        assert_eq!(detail_enabled_at(&flag), development_build());
        assert_eq!(
            render(detail_enabled_at(&flag), "t", DETAIL).contains(DETAIL),
            development_build()
        );
        set_detail_at(&flag, false).unwrap();
        assert!(!detail_enabled_at(&flag));
    }

    #[test]
    fn a_release_profile_build_is_production_whatever_its_version() {
        utils::build_info::set_version("9.9.9-dev+test");
        assert_eq!(development_build(), cfg!(debug_assertions));
    }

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
            Some(7),
            "{msg}"
        );
    }

    #[test]
    fn dev_text_carries_detail() {
        let msg = deny_with(true, DETAIL);
        assert!(msg.contains(DETAIL) && msg.contains("(ref "), "{msg}");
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
        let sink = utils::shared_buffer::SharedBuffer::default();
        let writer = sink.clone();
        let subscriber = tracing_subscriber::fmt()
            .with_writer(move || writer.clone())
            .with_ansi(false)
            .finish();
        let throttle = std::sync::Mutex::new(utils::time::RepeatThrottle::new(REFUSAL_WINDOW));
        let msg = tracing::subscriber::with_default(subscriber, || {
            tracing::callsite::rebuild_interest_cache();
            render_into(&throttle, std::time::Instant::now(), false, "t", DETAIL)
        });
        let log = sink.contents();
        let id = msg.rsplit("(ref ").next().unwrap().trim_end_matches(')');
        assert!(log.contains("audit") && log.contains(id), "{log}");
        assert!(log.contains("requires role 'admin'"), "{log}");
    }

    #[test]
    fn a_repeated_refusal_is_audited_once_per_window_with_its_count() {
        let sink = utils::shared_buffer::SharedBuffer::default();
        let writer = sink.clone();
        let subscriber = tracing_subscriber::fmt()
            .with_writer(move || writer.clone())
            .with_ansi(false)
            .with_max_level(tracing::Level::WARN)
            .finish();
        let throttle = std::sync::Mutex::new(utils::time::RepeatThrottle::new(REFUSAL_WINDOW));
        let now = std::time::Instant::now();
        tracing::subscriber::with_default(subscriber, || {
            tracing::callsite::rebuild_interest_cache();
            for _ in 0..50 {
                drop(render_into(&throttle, now, false, "t", DETAIL));
            }
            drop(render_into(
                &throttle,
                now + REFUSAL_WINDOW,
                false,
                "t",
                DETAIL,
            ));
        });
        let log = sink.contents();
        assert_eq!(log.matches("authorization refused").count(), 2, "{log}");
        assert!(log.contains("count=50"), "{log}");
    }
}
