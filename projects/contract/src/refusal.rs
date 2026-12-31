#[must_use]
pub fn deny(subject: &str, detail: &str) -> String {
    format!("{subject}: {}", reason(subject, detail))
}

#[must_use]
pub fn reason(subject: &str, detail: &str) -> String {
    render(&REFUSALS, std::time::Instant::now(), subject, detail)
}

#[must_use]
pub fn denied(subject: &str, detail: &str) -> crate::OrcaError {
    crate::OrcaError::forbidden(deny(subject, detail)).with_detail(detail)
}

type RefusalThrottle = utils::time::SharedRepeatThrottle<(String, String)>;

const REFUSAL_WINDOW: std::time::Duration = std::time::Duration::from_mins(1);

static REFUSALS: RefusalThrottle = RefusalThrottle::new(REFUSAL_WINDOW);

fn render(
    throttle: &RefusalThrottle,
    now: std::time::Instant,
    subject: &str,
    detail: &str,
) -> String {
    let id = utils::id::new();
    tracing::info!(target: "audit", correlation_id = %id, subject, detail, "authorization refused");
    if let Some(count) = throttle.admit((subject.to_owned(), detail.to_owned()), 1, now) {
        tracing::warn!(subject, detail, count, "authorization refusals");
    }
    format!("permission denied (ref {id})")
}

pub fn internal_error(subject: &str, detail: &str) -> String {
    let id = utils::id::new();
    tracing::error!(target: "audit", correlation_id = %id, subject, detail, "internal error");
    format!("internal error (ref {id})")
}

#[must_use]
pub fn is_audit_record(line: &str) -> bool {
    #[orca_macros::object(deserialize_only, no_schema, verbatim, no_clone, no_debug)]
    struct Target<'a> {
        #[orca(borrow)]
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

    fn deny_with(detail: &str) -> String {
        format!("t: {}", reason("t", detail))
    }

    #[test]
    fn a_denial_carries_its_detail_beside_a_generic_message() {
        let err = denied("t", DETAIL);
        assert_eq!(err.detail.as_deref(), Some(DETAIL));
        assert!(!err.message.contains("admin"), "{}", err.message);
    }

    #[test]
    fn production_text_is_generic_with_correlation_id() {
        let msg = deny_with(DETAIL);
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
        let throttle = RefusalThrottle::new(REFUSAL_WINDOW);
        let msg = scrub::sink::within(scrub::sink::capture(&sink), || {
            tracing::callsite::rebuild_interest_cache();
            render(&throttle, std::time::Instant::now(), "t", DETAIL)
        });
        let log = sink.contents();
        let id = msg.rsplit("(ref ").next().unwrap().trim_end_matches(')');
        assert!(log.contains("audit") && log.contains(id), "{log}");
        assert!(log.contains("requires role 'admin'"), "{log}");
    }

    #[test]
    fn every_refusal_is_audited_and_the_summary_warns_once_per_window() {
        let sink = utils::shared_buffer::SharedBuffer::default();
        let throttle = RefusalThrottle::new(REFUSAL_WINDOW);
        let now = std::time::Instant::now();
        scrub::sink::within(scrub::sink::capture(&sink), || {
            tracing::callsite::rebuild_interest_cache();
            for _ in 0..50 {
                drop(render(&throttle, now, "t", DETAIL));
            }
            drop(render(&throttle, now + REFUSAL_WINDOW, "t", DETAIL));
        });
        let log = sink.contents();
        assert_eq!(log.matches("authorization refused").count(), 51, "{log}");
        assert_eq!(log.matches("authorization refusals").count(), 2, "{log}");
        assert!(log.contains("count=50"), "{log}");
    }
}
