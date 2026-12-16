//! `orca-contract` — contract shared across every OrcaTool surface.
//!
//! Exposes the metadata traits (`OrcaToolDef`, `OrcaOp`), `OrcaError` /
//! `ErrorKind` / `OrcaResult`, `JsonAny`, the LLM protocol types
//! (`ToolCall`, `ToolDef`, `ToolResult`), and the runtime trait anchors —
//! `OrcaTool`, `ToolCtx`, `RemoteExec`.
//!
//! No inventory, no axum, no tokio — those live in `orca-dispatch`.

pub mod config;

/// Canonical hand-desugared async return for capability traits (no `async_trait`
/// macro, per the workspace rule). One definition here; every domain crate
/// (`unit`, `service`, …) re-uses it instead of redeclaring the alias.
pub type BoxFuture<'a, T> = std::pin::Pin<Box<dyn std::future::Future<Output = T> + Send + 'a>>;

/// Render an erased-invoke `Err(serde_json::Value)` into a human string for
/// proxy/host error messages. The erased-invoke boundary (the per-domain
/// `InvokeThunk`s and the loader's `BackendInvoke`) carries both args and
/// errors as `serde_json::Value` — the wire already produces a parsed value, so
/// there is no String hop. A `Value::String` is used verbatim (no surrounding
/// quotes); any other shape is JSON-rendered. This is the one place that
/// flattens an erased error `Value` back to text.
///
/// Plugin errors can echo upstream response bodies, so the rendered text is
/// secret-scrubbed before it reaches any caller.
#[allow(clippy::disallowed_types)]
pub fn render_invoke_error(err: &serde_json::Value) -> String {
    let text = match err {
        serde_json::Value::String(s) => s.clone(),
        other => utils::scrub::redact_json(other.clone()).to_string(),
    };
    redact_error_text(text)
}

fn redact_error_text(text: String) -> String {
    #[cfg(feature = "in-process")]
    let text = utils::scrub::redact_text(&text);
    text
}

/// Wraps a serialized [`OrcaError`] on the backend error wire, so an upstream
/// JSON body that happens to look like one stays plain text.
const ORCA_ERROR_ENVELOPE: &str = "orca_error";

/// A failed backend op as its wire `Value`: the enveloped [`OrcaError`] when
/// the chain holds one, so the far side can rebuild its kind, else the text.
/// The anyhow context wrapped around the `OrcaError` rides in its `context`.
#[allow(clippy::disallowed_types)] // backend error wire slot is an untyped Value
pub fn invoke_error_value(e: &anyhow::Error) -> serde_json::Value {
    let mut outer = Vec::new();
    for cause in e.chain() {
        let Some(oe) = cause.downcast_ref::<OrcaError>() else {
            outer.push(cause.to_string());
            continue;
        };
        let Ok(mut wire) = serde_json::to_value(oe) else {
            break;
        };
        if !outer.is_empty() {
            outer.extend(oe.context.clone());
            wire["context"] = serde_json::Value::String(outer.join(": "));
        }
        return serde_json::json!({ ORCA_ERROR_ENVELOPE: wire });
    }
    serde_json::Value::String(format!("{e:#}"))
}

/// The [`OrcaError`] a backend op's error `Value` carries, if it carries one,
/// secret-scrubbed like [`render_invoke_error`]. A plugin's refusal text goes
/// to the audit log; the caller gets the generic [`utils::refusal`] denial.
#[allow(clippy::disallowed_types)] // backend error wire slot is an untyped Value
pub fn invoke_error_kind(err: &serde_json::Value) -> Option<OrcaError> {
    let inner = err.get(ORCA_ERROR_ENVELOPE)?;
    let mut oe: OrcaError =
        serde_json::from_value(utils::scrub::redact_json(inner.clone())).ok()?;
    oe.message = redact_error_text(oe.message);
    oe.code = oe.code.map(redact_error_text);
    oe.context = oe.context.map(redact_error_text);
    if matches!(oe.kind, ErrorKind::Forbidden | ErrorKind::Unauthorized) {
        let detail = match oe.context.take() {
            Some(context) => format!("{context}: {}", oe.message),
            None => oe.message.clone(),
        };
        oe.message = utils::refusal::reason("plugin backend", &detail);
    }
    Some(oe)
}

mod def;
pub use def::{OrcaOp, OrcaToolDef};

mod error;
pub use error::{ErrorKind, OrcaError, OrcaResult};

pub mod json_any;

/// Shared pagination primitive for every `*.list` verb (PageParams + Page<T>).
pub mod paging;
/// Structured way out of a blocked state (automatic op or manual steps).
pub mod remediation;
pub use remediation::{
    ACTION_REQUIRED_FIELD, ActionItem, ActionState, Blocked, Completion, CompletionInput,
    FollowUpCall, ManualStep, ManualSteps, MissingAccess, Remediation, SaveTarget,
};
/// Dry-run plan returned by execute-gated tools (see `plan::ExecutionPlan`).
pub mod plan;
/// Per-verb risk level.
pub mod risk;
pub use risk::Risk;
/// Approval requests and their state machine.
pub mod approval;
/// Step-up policy and providers.
pub mod step_up;
// The re-export itself triggers the disallowed-type lint workspace-wide;
// defining + exposing the type is exactly what this crate exists to do.
#[allow(clippy::disallowed_types)]
pub use json_any::JsonAny;

mod types;
pub use types::{ToolCall, ToolDef, ToolResult};

#[cfg(all(test, feature = "in-process"))]
mod render_invoke_error_tests {
    use super::render_invoke_error;

    #[test]
    fn provider_error_tokens_reach_caller_redacted() {
        let err = serde_json::Value::String(
            r#"upstream 401: {"token":"abc123def456","ok":false} at https://api.example/v1?apikey=zz9988&x=1 Authorization: Bearer eyJhbGciOi.eyJzdWIi.c2ln"#
                .to_string(),
        );
        let out = render_invoke_error(&err);
        for leak in ["abc123def456", "zz9988", "eyJhbGciOi"] {
            assert!(!out.contains(leak), "{out}");
        }
        assert!(out.contains("upstream 401"), "{out}");
    }

    #[test]
    fn a_typed_provider_error_reaches_caller_redacted() {
        let oe =
            crate::OrcaError::not_found("lookup at https://api.example/v1?apikey=zz9988 failed")
                .with_code("Authorization: Bearer eyJhbGciOi.eyJzdWIi.c2ln");
        let wire = crate::invoke_error_value(&anyhow::Error::from(oe));
        let back = crate::invoke_error_kind(&wire).expect("typed");
        let shown = format!("{} {:?}", back.message, back.code);
        for leak in ["zz9988", "eyJhbGciOi"] {
            assert!(!shown.contains(leak), "{shown}");
        }
        assert!(back.message.contains("lookup at"), "{shown}");
    }

    #[test]
    fn a_plugin_refusal_reaches_caller_as_a_generic_denial() {
        let oe = crate::OrcaError::forbidden("requires role admin");
        let wire = crate::invoke_error_value(&anyhow::Error::from(oe));
        let back = crate::invoke_error_kind(&wire).expect("typed");
        assert_eq!(back.kind, crate::ErrorKind::Forbidden);
        assert!(back.message.contains("(ref "), "{}", back.message);
        if !utils::refusal::detail_enabled() {
            assert!(!back.message.contains("admin"), "{}", back.message);
        }
    }

    #[test]
    fn only_an_enveloped_orca_error_is_typed() {
        let upstream = serde_json::json!({"kind": "not_found", "message": "upstream body"});
        assert!(crate::invoke_error_kind(&upstream).is_none());
        let enveloped = serde_json::json!({"orca_error": upstream});
        let oe = crate::invoke_error_kind(&enveloped).expect("typed");
        assert_eq!(oe.kind, crate::ErrorKind::NotFound);
        assert_eq!(oe.message, "upstream body");
    }

    #[test]
    fn structured_provider_error_is_redacted() {
        let err = serde_json::json!({"message": "denied", "token": "abc123def456"});
        let out = render_invoke_error(&err);
        assert!(!out.contains("abc123def456"), "{out}");
        assert!(out.contains("denied"), "{out}");
    }
}

pub mod arg_hint;
pub use arg_hint::ArgRefusalHint;

pub mod cluster_roster;
mod ctx;
/// Ask every system the same question and merge the answers. `in-process`
/// only: it spawns, and a thin plugin links no tokio.
#[cfg(feature = "in-process")]
pub mod fanout;
pub mod mesh_relay;
#[cfg(feature = "in-process")]
pub mod swr;
pub use utils::invocation_scope;
pub mod grants;
pub mod identity_provision;
pub mod owner;
mod remote;
pub mod roles;
mod tool;

pub use cluster_roster::{AggregateClusterRoster, ClusterEntry, ClusterNode, ClusterRoster};
pub use ctx::{Outgoing, ToolCtx};
pub use remote::{CallerIdentity, PeerRef, RemoteExec};
pub use tool::OrcaTool;

pub mod topology;
pub use topology::TopologyClaim;

pub mod host_facts;
pub use host_facts::{HostFacts, HostFactsProvider};

pub mod secrets_backend;
pub use secrets_backend::SecretsBackend;

pub mod service_identity;
pub use service_identity::{ServicePrimitive, ServiceRegistration};

pub mod diagnostics;
pub use diagnostics::{DelegatedRepair, Finding, RepairOutcome, RepairSpec, Severity};

pub mod guest_exec;
pub use guest_exec::{ExecOutput, ExecRequest, GuestExec, GuestRef, WriteFileRequest};

pub mod health;

pub mod notification_source;

pub mod permissions;
pub use permissions::{PermCandidate, PermInfo, PermissionsProvider};

pub mod account;
pub use account::{AccountKind, AccountProvider};

pub mod template_kind;
pub use template_kind::{
    ApplyOutcome, ApplyRequest, CredentialSlotRef, DestroyRequest, PlanStep, RenderRequest,
    RenderedPayload, SecretRef, StatusOutcome, StatusRequest, TargetDescriptor, TemplateKindDecl,
    TemplateKindProvider, TemplateLayer, TemplateRef,
};

pub mod security;

pub mod tunnel;
pub mod vpn;

pub mod ups;
pub use ups::{UpsConfig, UpsConfigOutcome, UpsProvider, UpsState};

pub mod web;
pub use web::{WebProvider, WebRequest, WebResponse, WebRoute};

pub mod subprocess_env;

pub mod plugin;
pub use subprocess_env::{EnvProvider, EnvVar};

pub mod plugin_instrument;

pub mod backup;
pub use backup::{
    BackupGate, BackupPolicy, BackupRef, BackupSchedule, BackupSpec, BackupStrategy,
    BackupTargetBinding, BackupTargetRef, ONE_GIB, Placement, PolicySource, Resolved,
    RestorePayload, Retention, resolve_retention, resolve_schedule,
};

pub mod guard;
pub use guard::{GuardViolation, UnitFacts, UnitGuard, partition_violations};

pub mod sync;
pub use sync::{
    SyncProvider, SyncProviderError, SyncReconcileArgs, SyncReconcileOutcome, SyncStatusArgs,
    SyncStatusOutcome, SyncTargetError, SyncTargetHealth, SyncTargetSpec,
};

pub mod unit;
