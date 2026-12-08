//! Who a container start/stop/restart runs as, the one authorization rule for
//! it, and the audit record every attempt writes. Core is the sole gate; the
//! principal a runtime adapter receives is for attribution only.

use serde::Serialize;

use crate::CallerIdentity;

pub const REQUIRED_ROLE: &str = "admin";

/// Never deserialized: a principal crosses a process boundary only as the
/// Invoke frame's verified caller or system flag.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "kind", content = "identity", rename_all = "snake_case")]
pub enum Principal {
    /// orca's own remediation loop. Constructed only by the daemon reconcile
    /// tick; never from a request.
    Daemon,
    User(CallerIdentity),
    /// No verified identity. Fails closed.
    Unknown,
}

std::thread_local! {
    static INVOKE_PRINCIPAL: std::cell::RefCell<Principal> =
        const { std::cell::RefCell::new(Principal::Unknown) };
}

/// Run `f` with `principal` as the identity of the backend op being served.
/// Only the plugin serve loop calls this, with the identity from the Invoke
/// frame; a plugin-side decoder never takes identity from its args.
pub fn with_invoke_principal<R>(principal: Principal, f: impl FnOnce() -> R) -> R {
    let previous = INVOKE_PRINCIPAL.with(|p| p.replace(principal));
    let out = f();
    INVOKE_PRINCIPAL.with(|p| p.replace(previous));
    out
}

/// The identity of the backend op being served on this thread; `Unknown`
/// outside [`with_invoke_principal`].
pub fn invoke_principal() -> Principal {
    INVOKE_PRINCIPAL.with(|p| p.borrow().clone())
}

impl Principal {
    /// The backend call that carries this principal to an out-of-process
    /// provider in the Invoke frame.
    #[cfg(feature = "in-process")]
    pub fn backend_call(&self) -> crate::invocation_scope::BackendCall {
        use crate::invocation_scope::{BackendCall, VerbCaller};
        match self {
            Self::Daemon => BackendCall::daemon(),
            Self::User(c) => BackendCall::acting_for(Some(VerbCaller {
                user_id: c.user_id.clone(),
                username: c.username.clone(),
                role: c.role.clone(),
                can_mutate: c.can_mutate,
            })),
            Self::Unknown => BackendCall::acting_for(None),
        }
    }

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

/// `code` of the `Unauthorized` error a caller with no verified identity gets.
pub const SIGN_IN_CODE: &str = "auth.sign_in";

/// The `Unauthorized` error for a caller with no verified identity. Its
/// remediation is operator steps only: it carries no tool, args or credentials.
pub fn sign_in_required(verb: &str) -> crate::OrcaError {
    crate::OrcaError::unauthorized(format!("{verb}: sign in required"))
        .with_code(SIGN_IN_CODE)
        .with_remediation(
            crate::remediation::ManualSteps::new("this action needs a signed-in user")
                .step(
                    "Sign in",
                    "Run `orca auth login` in a terminal on this host, or sign in in the browser.",
                )
                .command("orca auth login"),
        )
}

/// Refuse anything but the daemon or an admin user, writing the refusal to the
/// audit log. No verified identity is `Unauthorized` with sign-in steps; a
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
        return Err(sign_in_required(op.verb()));
    }
    Err(crate::OrcaError::forbidden(utils::refusal::deny(
        op.verb(),
        "not permitted",
    )))
}

/// [`authorize`], then an audit guard for the call it allows.
pub fn begin(
    op: LifecycleOp,
    principal: &Principal,
    runtime: &str,
    container: &str,
) -> Result<Audit, crate::OrcaError> {
    authorize(&op, principal, runtime, container)?;
    let audit = Audit {
        op,
        principal: principal.clone(),
        runtime: runtime.to_string(),
        container: container.to_string(),
        finished: false,
    };
    audit.write(Outcome::Started);
    Ok(audit)
}

/// The audit record for one allowed call. Dropped unfinished (the caller's
/// future was cancelled after the action may have started), it records
/// [`Outcome::Unknown`].
#[must_use = "finish the audit with the call's outcome"]
pub struct Audit {
    op: LifecycleOp,
    principal: Principal,
    runtime: String,
    container: String,
    finished: bool,
}

impl Audit {
    pub fn finish(mut self, outcome: Outcome) {
        self.finished = true;
        self.write(outcome);
    }

    fn write(&self, outcome: Outcome) {
        record(
            &self.op,
            &self.principal,
            &self.runtime,
            &self.container,
            outcome,
        );
    }
}

impl Drop for Audit {
    fn drop(&mut self) {
        if !self.finished {
            self.write(Outcome::Unknown);
        }
    }
}

/// True when `e` is this system's no-identity error from [`authorize`]. A
/// peer's relayed sign-in error is `Forbidden`, so it never matches.
pub fn is_sign_in_required(e: &anyhow::Error) -> bool {
    e.downcast_ref::<crate::OrcaError>().is_some_and(|oe| {
        oe.kind == crate::ErrorKind::Unauthorized && oe.code.as_deref() == Some(SIGN_IN_CODE)
    })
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
    fn only_the_daemon_and_admins_are_authorized() {
        let op = &LifecycleOp::Stop;
        assert!(authorize(op, &Principal::Daemon, "docker", "web").is_ok());
        assert!(authorize(op, &Principal::User(who("admin")), "docker", "web").is_ok());
        assert!(authorize(op, &Principal::User(who("member")), "docker", "web").is_err());
        assert!(authorize(op, &Principal::Unknown, "docker", "web").is_err());
        assert!(authorize(op, &Principal::from_verified(None), "docker", "web").is_err());
    }

    #[test]
    fn no_caller_is_unauthorized_with_manual_sign_in_steps() {
        let err = authorize(&LifecycleOp::Start, &Principal::Unknown, "docker", "web").unwrap_err();
        assert_eq!(err.kind, crate::ErrorKind::Unauthorized);
        assert_eq!(err.code.as_deref(), Some(SIGN_IN_CODE));
        assert!(!err.to_string().contains("admin"), "{err}");
        assert!(is_sign_in_required(&err.into()));
    }

    #[test]
    fn the_sign_in_remediation_carries_no_tool_args_or_credentials() {
        let err = sign_in_required("container.stop");
        let Some(crate::remediation::Remediation::Manual(steps)) = err.remediation.as_deref()
        else {
            panic!("manual steps expected: {:?}", err.remediation);
        };
        assert!(
            steps
                .steps
                .iter()
                .any(|s| s.detail.contains("orca auth login"))
        );
        let wire = serde_json::to_value(&err)
            .unwrap()
            .to_string()
            .to_lowercase();
        for field in [
            "\"tool\"",
            "\"args\"",
            "password",
            "token",
            "secret",
            "credential",
        ] {
            assert!(!wire.contains(field), "{field} in {wire}");
        }
    }

    #[test]
    fn an_audit_dropped_before_it_finishes_records_unknown() {
        // Tests on other threads emitting the same callsite race tracing's
        // interest cache, so the body runs alone in a child process.
        const CHILD_ENV: &str = "ORCA_TEST_LIFECYCLE_AUDIT_CHILD";
        if std::env::var_os(CHILD_ENV).is_none() {
            let out = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "container_lifecycle::tests::an_audit_dropped_before_it_finishes_records_unknown",
                    "--exact",
                    "--test-threads=1",
                ])
                .env(CHILD_ENV, "1")
                .output()
                .unwrap();
            let stdout = String::from_utf8_lossy(&out.stdout);
            assert!(
                out.status.success() && stdout.contains("1 passed"),
                "{stdout}"
            );
            return;
        }
        let lines = std::sync::Arc::new(std::sync::Mutex::new(Vec::<u8>::new()));
        let sink = lines.clone();
        let subscriber = tracing_subscriber::fmt()
            .with_writer(move || Writer(sink.clone()))
            .with_ansi(false)
            .finish();
        tracing::subscriber::with_default(subscriber, || {
            tracing::callsite::rebuild_interest_cache();
            let cancelled = begin(LifecycleOp::Stop, &Principal::Daemon, "docker", "a").unwrap();
            drop(cancelled);
            begin(LifecycleOp::Stop, &Principal::Daemon, "docker", "b")
                .unwrap()
                .finish(Outcome::Ok);
        });
        let log = String::from_utf8(lines.lock().unwrap().clone()).unwrap();
        let outcomes = |c: &str| -> Vec<&str> {
            log.lines()
                .filter(|l| l.contains(&format!("container=\"{c}\"")))
                .filter_map(|l| l.split("outcome=\"").nth(1)?.split('"').next())
                .collect()
        };
        assert_eq!(outcomes("a"), ["started", "unknown"], "{log}");
        assert_eq!(outcomes("b"), ["started", "ok"], "{log}");
    }

    struct Writer(std::sync::Arc<std::sync::Mutex<Vec<u8>>>);

    impl std::io::Write for Writer {
        fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(b);
            Ok(b.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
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
