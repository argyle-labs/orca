//! Authorization refusals. A caller never learns which role, grant, or
//! allowlist entry would have succeeded, nor its own role: outside dev mode the
//! returned text is a generic denial plus an opaque correlation id, and the
//! specifics go only to the `audit` tracing target under that same id.
//!
//! The generic text keeps "permission denied" so `probe_error` still classifies
//! it as permanent, distinct from transport errors.

/// Dev mode, as decided by the daemon: the `ORCA_DEV` env var, a `-dev`
/// compiled version, or the persisted `DaemonMode::Dev`. Never caller-settable.
pub fn is_dev() -> bool {
    let env_flag = std::env::var("ORCA_DEV")
        .map(|v| !v.is_empty() && v != "0" && !v.eq_ignore_ascii_case("false"))
        .unwrap_or(false);
    env_flag || crate::build_info::version().contains("-dev") || persisted_dev()
}

#[cfg(feature = "state")]
fn persisted_dev() -> bool {
    crate::state::read()
        .ok()
        .flatten()
        .is_some_and(|s| matches!(s.mode, crate::state::DaemonMode::Dev))
}

#[cfg(not(feature = "state"))]
fn persisted_dev() -> bool {
    false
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
