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

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LifecycleOp {
    Start,
    Stop,
    Restart,
    Unwedge,
    Unhold,
    /// `container.update`: reconcile, unhold or unwedge as one authorization.
    Update,
    /// Any other runtime-unit mutation, carrying its full op name
    /// (`lxc.kill`, `container.delete`).
    Other(String),
}

impl LifecycleOp {
    pub fn verb(&self) -> &str {
        match self {
            Self::Start => "container.start",
            Self::Stop => "container.stop",
            Self::Restart => "container.restart",
            Self::Unwedge => "container.unwedge",
            Self::Unhold => "container.unhold",
            Self::Update => "container.update",
            Self::Other(name) => name,
        }
    }

    /// The op for unit op `name` = `<kind>.<action>`.
    pub fn for_unit_op(name: &str, action: &str) -> Self {
        match (name.starts_with("container."), action) {
            (true, "start") => Self::Start,
            (true, "stop") => Self::Stop,
            (true, "restart") => Self::Restart,
            _ => Self::Other(name.to_string()),
        }
    }
}

pub use utils::lifecycle_audit::Outcome;

/// `code` of the `Unauthorized` error a caller with no verified identity gets;
/// its remediation is the `auth.login` call that fixes it.
pub const SIGN_IN_CODE: &str = "auth.sign_in";

/// The tool a [`SIGN_IN_CODE`] error points at.
pub const SIGN_IN_TOOL: &str = "auth.login";

/// Refuse anything but the daemon or an admin user, writing the refusal to the
/// audit log. No verified identity is `Unauthorized` with a sign-in action; a
/// signed-in caller without the role is `Forbidden`. Neither names a role.
pub fn authorize(
    op: &LifecycleOp,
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
    record(op, principal, runtime, container, Outcome::Refused);
    if matches!(principal, Principal::Unknown) {
        return Err(
            crate::OrcaError::unauthorized(format!("{}: sign in required", op.verb()))
                .with_code(SIGN_IN_CODE)
                .with_remediation(crate::remediation::Remediation::Automatic {
                    tool: SIGN_IN_TOOL.into(),
                    args: crate::json_any::JsonAny(serde_json::Value::Null),
                }),
        );
    }
    Err(crate::OrcaError::forbidden(utils::refusal::deny(
        op.verb(),
        "not permitted",
    )))
}

/// True when `e` is the no-identity error [`authorize`] returns.
pub fn is_sign_in_required(e: &anyhow::Error) -> bool {
    e.downcast_ref::<crate::OrcaError>()
        .is_some_and(|oe| oe.code.as_deref() == Some(SIGN_IN_CODE))
}

pub fn record(
    op: &LifecycleOp,
    principal: &Principal,
    runtime: &str,
    container: &str,
    outcome: Outcome,
) {
    utils::lifecycle_audit::record(&utils::lifecycle_audit::LifecycleRecord {
        verb: op.verb(),
        caller: principal.name(),
        caller_id: principal.id(),
        role: principal.role(),
        runtime,
        container,
        outcome,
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
        let op = &LifecycleOp::Stop;
        assert!(authorize(op, &Principal::Daemon, "docker", "web").is_ok());
        assert!(authorize(op, &Principal::User(who("admin")), "docker", "web").is_ok());
        assert!(authorize(op, &Principal::User(who("member")), "docker", "web").is_err());
        assert!(authorize(op, &Principal::Unknown, "docker", "web").is_err());
        assert!(authorize(op, &Principal::from_verified(None), "docker", "web").is_err());
    }

    #[test]
    fn no_caller_is_unauthorized_with_a_sign_in_action() {
        let err = authorize(&LifecycleOp::Start, &Principal::Unknown, "docker", "web").unwrap_err();
        assert_eq!(err.kind, crate::ErrorKind::Unauthorized);
        assert_eq!(err.code.as_deref(), Some(SIGN_IN_CODE));
        assert!(matches!(
            err.remediation.as_deref(),
            Some(crate::remediation::Remediation::Automatic { tool, .. }) if tool == SIGN_IN_TOOL
        ));
        assert!(!err.to_string().contains("admin"), "{err}");
        assert!(is_sign_in_required(&err.into()));
    }

    #[test]
    fn a_signed_in_non_admin_is_forbidden_without_a_sign_in_action() {
        let err = authorize(
            &LifecycleOp::Start,
            &Principal::User(who("member")),
            "docker",
            "web",
        )
        .unwrap_err();
        assert_eq!(err.kind, crate::ErrorKind::Forbidden);
        assert!(err.code.is_none() && err.remediation.is_none());
    }

    #[test]
    fn only_container_start_stop_restart_map_to_named_ops() {
        assert_eq!(
            LifecycleOp::for_unit_op("container.stop", "stop"),
            LifecycleOp::Stop
        );
        assert_eq!(
            LifecycleOp::for_unit_op("lxc.stop", "stop"),
            LifecycleOp::Other("lxc.stop".into())
        );
        assert_eq!(
            LifecycleOp::for_unit_op("container.kill", "kill").verb(),
            "container.kill"
        );
    }

    #[test]
    fn a_refusal_names_no_role() {
        let err = authorize(
            &LifecycleOp::Start,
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
