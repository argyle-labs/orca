//! Who a container start/stop/restart runs as, the one authorization rule for
//! it, and the audit record every attempt writes. Core is the sole gate; the
//! principal a runtime adapter receives is for attribution only.

use serde::{Deserialize, Serialize};

use crate::CallerIdentity;

pub const REQUIRED_ROLE: &str = "admin";

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "identity", rename_all = "snake_case")]
pub enum Principal {
    /// orca's own remediation loop. Constructed only by the daemon reconcile
    /// tick; never from a request.
    Daemon,
    User(CallerIdentity),
    /// No principal on the wire, or one this build does not recognise. Fails
    /// closed.
    #[default]
    #[serde(other)]
    Unknown,
}

impl Principal {
    pub fn from_verified(caller: Option<&CallerIdentity>) -> Self {
        caller.map_or(Self::Unknown, |c| Self::User(c.clone()))
    }

    fn name(&self) -> &str {
        match self {
            Self::Daemon => "orca",
            Self::User(c) => &c.username,
            Self::Unknown => "unknown",
        }
    }

    fn id(&self) -> &str {
        match self {
            Self::User(c) => &c.user_id,
            Self::Daemon | Self::Unknown => "",
        }
    }

    fn role(&self) -> &str {
        match self {
            Self::User(c) => &c.role,
            Self::Daemon | Self::Unknown => "",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LifecycleOp {
    Start,
    Stop,
    Restart,
    Unwedge,
    /// `container.update`: reconcile, unhold or unwedge as one authorization.
    Update,
}

impl LifecycleOp {
    pub fn verb(self) -> &'static str {
        match self {
            Self::Start => "container.start",
            Self::Stop => "container.stop",
            Self::Restart => "container.restart",
            Self::Unwedge => "container.unwedge",
            Self::Update => "container.update",
        }
    }

    pub fn from_action(action: &str) -> Option<Self> {
        match action {
            "start" => Some(Self::Start),
            "stop" => Some(Self::Stop),
            "restart" => Some(Self::Restart),
            _ => None,
        }
    }
}

/// Refuse anything but the daemon or an admin user, writing the refusal to the
/// audit log. The caller-facing error names no roles.
pub fn authorize(
    op: LifecycleOp,
    principal: &Principal,
    runtime: &str,
    container: &str,
) -> Result<(), crate::OrcaError> {
    let allowed = match principal {
        Principal::Daemon => true,
        Principal::User(c) => c.satisfies(REQUIRED_ROLE),
        Principal::Unknown => false,
    };
    if allowed {
        return Ok(());
    }
    record(op, principal, runtime, container, false, true);
    Err(crate::OrcaError::forbidden(utils::refusal::deny(
        op.verb(),
        "not permitted",
    )))
}

pub fn record(
    op: LifecycleOp,
    principal: &Principal,
    runtime: &str,
    container: &str,
    ok: bool,
    refused: bool,
) {
    utils::lifecycle_audit::record(&utils::lifecycle_audit::LifecycleRecord {
        verb: op.verb(),
        caller: principal.name(),
        caller_id: principal.id(),
        role: principal.role(),
        runtime,
        container,
        ok,
        refused,
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn who(role: &str) -> CallerIdentity {
        CallerIdentity {
            user_id: "u1".into(),
            username: "alice".into(),
            role: role.into(),
            can_mutate: true,
        }
    }

    #[test]
    fn an_absent_or_unrecognised_principal_decodes_to_unknown() {
        #[derive(Deserialize)]
        struct Arg {
            #[serde(default)]
            principal: Principal,
        }
        let a: Arg = serde_json::from_str(r#"{"id":"web"}"#).unwrap();
        assert_eq!(a.principal, Principal::Unknown);
        let a: Arg = serde_json::from_str(r#"{"principal":{"kind":"robot"}}"#).unwrap();
        assert_eq!(a.principal, Principal::Unknown);
        let user = Principal::User(who("admin"));
        let back: Principal = serde_json::from_value(serde_json::to_value(&user).unwrap()).unwrap();
        assert_eq!(back, user);
    }

    #[test]
    fn only_the_daemon_and_admins_are_authorized() {
        let op = LifecycleOp::Stop;
        assert!(authorize(op, &Principal::Daemon, "docker", "web").is_ok());
        assert!(authorize(op, &Principal::User(who("admin")), "docker", "web").is_ok());
        assert!(authorize(op, &Principal::User(who("member")), "docker", "web").is_err());
        assert!(authorize(op, &Principal::Unknown, "docker", "web").is_err());
        assert!(authorize(op, &Principal::from_verified(None), "docker", "web").is_err());
    }

    #[test]
    fn a_refusal_names_no_role() {
        let err = authorize(
            LifecycleOp::Start,
            &Principal::User(who("member")),
            "docker",
            "web",
        )
        .unwrap_err();
        assert_eq!(err.kind, crate::ErrorKind::Forbidden);
        let text = err.to_string();
        assert!(
            !text.contains("admin") && !text.contains("member"),
            "{text}"
        );
    }
}
