pub mod config;

pub use utils::BoxFuture;

pub const API_VERSION: &str = "1";

#[expect(
    clippy::disallowed_types,
    reason = "the backend error wire carries untyped JSON from plugins"
)]
#[must_use]
pub fn render_invoke_error(err: &serde_json::Value) -> String {
    let text = match err {
        serde_json::Value::String(s) => s.clone(),
        other @ (serde_json::Value::Null
        | serde_json::Value::Bool(_)
        | serde_json::Value::Number(_)
        | serde_json::Value::Array(_)
        | serde_json::Value::Object(_)) => scrub::redact_json(other.clone()).to_string(),
    };
    redact_error_text(&text)
}

#[cfg(feature = "in-process")]
fn redact_error_text(text: &str) -> String {
    scrub::redact_text(text)
}

#[cfg(not(feature = "in-process"))]
fn redact_error_text(text: &str) -> String {
    text.to_owned()
}

const ORCA_ERROR_ENVELOPE: &str = "orca_error";

#[expect(
    clippy::disallowed_types,
    reason = "the backend error wire carries untyped JSON from plugins"
)]
#[must_use]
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
            outer.extend(oe.context.as_deref().map(str::to_owned));
            if let Some(fields) = wire.as_object_mut() {
                fields.insert(
                    "context".to_owned(),
                    serde_json::Value::String(outer.join(": ")),
                );
            }
        }
        return serde_json::json!({ ORCA_ERROR_ENVELOPE: wire });
    }
    serde_json::Value::String(format!("{e:#}"))
}

#[expect(
    clippy::disallowed_types,
    reason = "the backend error wire carries untyped JSON from plugins"
)]
#[must_use]
pub fn invoke_error_kind(err: &serde_json::Value) -> Option<OrcaError> {
    let inner = err.get(ORCA_ERROR_ENVELOPE)?;
    let mut oe: OrcaError = serde_json::from_value(scrub::redact_json(inner.clone())).ok()?;
    oe.message = redact_error_text(&oe.message);
    oe.code = oe
        .code
        .as_ref()
        .map(|code| ErrorCode::from(redact_error_text(code.as_str())));
    oe.context = oe
        .context
        .as_deref()
        .map(|context| redact_error_text(context).into_boxed_str());
    if matches!(oe.kind, ErrorKind::Forbidden | ErrorKind::Unauthorized) {
        let detail = match oe.context.take() {
            Some(context) => format!("{context}: {}", oe.message),
            None => oe.message.clone(),
        };
        oe.message = refusal::reason("plugin backend", &detail);
        oe.detail = Some(detail.into_boxed_str());
    }
    Some(oe)
}

mod def;
pub use def::{OrcaOp, OrcaToolDef, OwnedTarget};

mod error;
mod error_code;
pub use error::{ErrorKind, OrcaError, OrcaResult};
pub use error_code::ErrorCode;

pub mod json_any;

pub mod api;
pub mod channel;
pub mod paging;
pub mod patch;
pub mod refusal;
pub mod remediation;
pub mod resource;
pub mod view;
pub use remediation::{
    ACTION_REQUIRED_FIELD, ActionItem, ActionState, Blocked, Completion, CompletionInput,
    FollowUpCall, ManualStep, ManualSteps, MissingAccess, Remediation, Remedy, SaveTarget,
};
pub mod plan;
pub mod risk;
pub mod rules;
pub use risk::Risk;

pub use utils::extension::*;
pub mod approval;
pub mod step_up;
pub mod transport;
pub use json_any::JsonAny;

mod types;
pub use types::{ToolCall, ToolDef, ToolResult};

#[cfg(all(test, feature = "in-process"))]
mod render_invoke_error_tests {
    use super::render_invoke_error;

    #[test]
    fn provider_error_tokens_reach_caller_redacted() {
        let err = serde_json::Value::String(
            r#"upstream 401: {"token":"abc123def456","ok":false} at https://api.example/v1?apikey=zz9988&x=1 Authorization: Bearer eyJhbGciOi.eyJzdWIi.c2ln"#.to_owned(),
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
        assert!(!back.message.contains("admin"), "{}", back.message);
        assert_eq!(back.detail.as_deref(), Some("requires role admin"));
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
pub mod config_format;
mod ctx;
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
pub use ctx::{Outgoing, PluginPrincipal, ToolCtx};
pub use remote::{CallerIdentity, InPersonSession, PeerRef, RemoteCallOrigin, RemoteExec};
pub use tool::OrcaTool;

pub mod topology;
pub mod tz;
pub use topology::TopologyClaim;

pub mod host_facts;
pub use host_facts::{HostFacts, HostFactsProvider, MountUsage};

pub mod secret_arg;
pub use secret_arg::{SecretRefArg, SecretRefResolver};
pub mod secrets_backend;
pub mod tool_domain;
pub use secrets_backend::SecretsBackend;

pub mod service_identity;
pub use service_identity::{ServicePrimitive, ServiceRegistration};

pub mod diagnostics;
pub use diagnostics::{Finding, Severity};

pub mod guest_exec;
pub use guest_exec::{ExecOutput, ExecRequest, GuestExec, GuestRef, WriteFileRequest};

pub mod health;

#[cfg(feature = "in-process")]
mod backend_thunk;
pub mod notification_source;
#[cfg(feature = "in-process")]
pub mod seam;
#[cfg(feature = "in-process")]
pub mod secret_resolver;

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

pub mod agent_host;
pub mod change_host;
pub mod download;
pub mod forge;
pub mod host_reclaim;
pub mod host_registry;
pub mod model_backend;
pub mod release_host;
pub mod runner_host;
pub mod security;

pub mod tunnel;
pub mod vpn;

pub mod area;
pub mod automation;
pub mod cert;
pub mod device;
pub mod dns;
pub mod network;
pub mod provider_registry;
pub mod proxy;
pub mod route;
#[cfg(any(test, feature = "testing"))]
pub mod testing;

pub mod app_logs;
pub mod registry;
pub mod schedule;
pub mod task;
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

pub mod catalog_generation;
pub mod unit;
