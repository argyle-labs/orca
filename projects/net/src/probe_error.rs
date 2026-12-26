/// Whether a failed probe is worth retrying.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProbeErrorClass {
    /// Expected during a restart — keep polling until the gate's deadline.
    Transient,
    /// Retrying cannot help. The gate should fail immediately and report why.
    Permanent,
}

/// Substrings that mark a probe failure as unretryable. Matched
/// case-insensitively against the full error chain text.
const PERMANENT_MARKERS: &[&str] = &[
    "unknown tool",
    "unsupported verb",
    "unknown verb",
    "no such tool",
    "unauthorized",
    "forbidden",
    "permission denied",
    "not allowed",
    "requires role",
    "signed caller token",
    "mesh/exec refused",
    "no pinned bootstrap key",
    "unknown peer",
];

/// Classify a probe error by its text.
#[must_use]
pub fn classify(err: &str) -> ProbeErrorClass {
    let lower = err.to_ascii_lowercase();
    if PERMANENT_MARKERS.iter().any(|m| lower.contains(m)) {
        ProbeErrorClass::Permanent
    } else {
        ProbeErrorClass::Transient
    }
}

/// Convenience over anything `Display` — the shape errors arrive in.
pub fn classify_err<E: std::fmt::Display>(err: &E) -> ProbeErrorClass {
    classify(&err.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_real_rc2_to_rc3_verb_mismatch_is_permanent() {
        assert_eq!(
            classify(
                "peer returned error: internal error: dispatch mesh-relayed tool \
                 'system.list': unknown tool: system.list"
            ),
            ProbeErrorClass::Permanent
        );
    }

    #[test]
    fn matching_is_case_insensitive() {
        assert_eq!(
            classify("UNKNOWN TOOL: system.list"),
            ProbeErrorClass::Permanent
        );
    }

    #[test]
    fn active_refusal_is_permanent() {
        for err in [
            "Unauthorized",
            "403 Forbidden",
            "permission denied",
            "t: permission denied (ref 0193b6a4-7c2e-7d1a-9f00-000000000001)",
            "verb not allowed for this token",
            "no pinned bootstrap key for this identity",
        ] {
            assert_eq!(classify(err), ProbeErrorClass::Permanent, "{err:?}");
        }
    }

    #[test]
    fn restart_window_errors_stay_transient() {
        for err in [
            "connect 10.0.0.9:12002: Connection refused (os error 61)",
            "connect 10.0.0.9:12002: Host is down (os error 64)",
            "No route to host (os error 65)",
            "Operation timed out (os error 60)",
            "tls handshake eof",
            "error sending request: connection closed before message completed",
            "EOF while parsing a value",
            "",
        ] {
            assert_eq!(
                classify(err),
                ProbeErrorClass::Transient,
                "{err:?} must stay retryable — it happens during a normal restart"
            );
        }
    }

    #[test]
    fn a_mesh_exec_role_refusal_is_permanent() {
        assert_eq!(
            classify(
                "peer returned error: internal error: mesh/exec refused: \
                 system.update: permission denied (ref 0190a8f0-0000-7000-8000-000000000000); \
                 no signed caller token was presented"
            ),
            ProbeErrorClass::Permanent
        );
    }

    #[test]
    fn refused_discriminates_authorization_from_connection() {
        assert_eq!(
            classify("mesh/exec refused: system.update: permission denied (ref x)"),
            ProbeErrorClass::Permanent
        );
        assert_eq!(
            classify("connect 10.0.0.60:12002: Connection refused (os error 61)"),
            ProbeErrorClass::Transient
        );
    }

    #[test]
    fn classify_err_routes_through_display() {
        let e = std::io::Error::other("unknown tool: system.list");
        assert_eq!(classify_err(&e), ProbeErrorClass::Permanent);
    }
}
