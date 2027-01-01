use std::sync::{Arc, LazyLock, RwLock};
use utils::json::JsonRpcValue;
use utils::op_wire::{decode_args, encode_reply, op_error, op_failed};
use utils::sync::RwLockExt;

use anyhow::Result;

use crate::BoxFuture;

#[orca_macros::object(
    copy,
    eq,
    rename_all = "lowercase",
    description = "How serious a [`Finding`] is. Ordered least→most severe."
)]
#[schemars(rename = "DiagnosticSeverity")]
pub enum Severity {
    #[orca(description = "Healthy — the checked state matches known-good.")]
    Ok,
    #[orca(description = "Informational nudge; nothing wrong, an optional improvement.")]
    Info,
    #[orca(description = "Degraded — works but should be fixed (the common actionable case).")]
    Warn,
    #[orca(description = "Broken — needs attention.")]
    Crit,
}

#[orca_macros::object(
    verbatim,
    description = "One diagnosed condition, deduplicated by `(source, kind, subject)`. Stored as an alert that resolves in place once the condition clears."
)]
#[schemars(rename = "DiagnosticFinding")]
pub struct Finding {
    #[orca(
        default,
        description = "Provider that reported it; stamped by core from the registry key."
    )]
    pub source: String,
    #[orca(description = "What is wrong, stable within its source (e.g. `\"write-denied\"`).")]
    pub kind: String,
    #[orca(description = "What it is wrong with (e.g. a share id or mount target).")]
    pub subject: String,
    pub severity: Severity,
    pub cause: String,
    #[orca(default)]
    pub detail: String,
    #[orca(
        optional,
        description = "The way out. An automatic one is applied by planning its tool and applying the plan with `activities.patch`."
    )]
    pub remediation: Option<crate::Remediation>,
}

#[orca_macros::object(
    default,
    verbatim,
    description = "Filter for a `diagnose` fan-out. Empty = diagnose everything."
)]
pub struct DiagnoseArgs {
    #[orca(
        optional,
        description = "Restrict to a single provider by registry name. `None` = all providers."
    )]
    pub provider: Option<String>,
}

#[orca_macros::seam(
    description = "Audits a domain for problems; open findings become alerts carrying their remediation.",
    feeds = "alerts",
    domain = "diagnostics",
    register = register_provider,
    deregister = deregister_provider,
)]
pub trait DiagnosticsProvider: Send + Sync {
    fn name(&self) -> &str;

    fn diagnose(&self, args: DiagnoseArgs) -> BoxFuture<'_, Result<Vec<Finding>>>;
}

pub type AuditRun = fn() -> BoxFuture<'static, Result<Vec<Finding>>>;

#[derive(Debug, Clone, Copy)]
pub struct Audit {
    pub name: &'static str,
    pub run: AuditRun,
}

impl DiagnosticsProvider for Audit {
    fn name(&self) -> &str {
        self.name
    }

    fn diagnose(&self, _args: DiagnoseArgs) -> BoxFuture<'_, Result<Vec<Finding>>> {
        (self.run)()
    }
}

static SYSTEM_CTX: std::sync::OnceLock<fn() -> Result<crate::ToolCtx>> = std::sync::OnceLock::new();

pub fn set_system_ctx(make: fn() -> Result<crate::ToolCtx>) {
    if SYSTEM_CTX.set(make).is_err() {
        tracing::warn!("the audit system context is already set");
    }
}

pub fn system_ctx() -> Result<crate::ToolCtx> {
    SYSTEM_CTX
        .get()
        .ok_or_else(|| anyhow::anyhow!("audits run inside the daemon, which sets their context"))
        .and_then(|make| make())
}

pub mod audits {
    pub const STORAGE_REPLICATION: &str = "storage-replication";
    pub const BACKUP_SAFETY: &str = "backup-safety";
    pub const CONTAINER_PUBLISH: &str = "container-publish";
    pub const DISK_LOGS: &str = "disk-logs";
    pub const MEDIA_SERIES: &str = "media-series";
    pub const MEDIA_PARITY: &str = "media-parity";
}

pub fn register_audit(name: &'static str, run: AuditRun) {
    register_provider(Arc::new(Audit { name, run }));
}

#[must_use]
pub fn finding(
    kind: impl Into<String>,
    subject: impl Into<String>,
    severity: Severity,
    cause: impl Into<String>,
    detail: impl Into<String>,
) -> Finding {
    Finding {
        source: String::new(),
        kind: kind.into(),
        subject: subject.into(),
        severity,
        cause: cause.into(),
        detail: detail.into(),
        remediation: None,
    }
}

static GLOBAL: LazyLock<RwLock<Vec<Arc<dyn DiagnosticsProvider>>>> =
    LazyLock::new(|| RwLock::new(Vec::new()));

pub fn register_provider(provider: Arc<dyn DiagnosticsProvider>) {
    let mut g = GLOBAL.write_now();
    let name = provider.name().to_owned();
    if let Some(slot) = g.iter_mut().find(|p| p.name() == name) {
        *slot = provider;
    } else {
        g.push(provider);
    }
}

pub fn providers() -> Vec<Arc<dyn DiagnosticsProvider>> {
    GLOBAL.read_now().clone()
}

pub fn deregister_provider(name: &str) -> bool {
    let mut g = GLOBAL.write_now();
    let before = g.len();
    g.retain(|p| p.name() != name);
    before != g.len()
}

pub async fn diagnose(args: DiagnoseArgs) -> Vec<Finding> {
    let mut out = Vec::new();
    for p in providers() {
        if let Some(want) = &args.provider
            && p.name() != want
        {
            continue;
        }
        let source = p.name().to_owned();
        match p.diagnose(args.clone()).await {
            Ok(findings) => out.extend(findings.into_iter().map(|f| Finding {
                source: source.clone(),
                ..f
            })),
            Err(e) => out.push(Finding {
                source: source.clone(),
                kind: "provider-error".to_owned(),
                subject: source.clone(),
                severity: Severity::Crit,
                cause: format!("Provider '{source}' failed to diagnose"),
                detail: e.to_string(),
                remediation: None,
            }),
        }
    }
    out
}

#[cfg(feature = "in-process")]
pub use crate::backend_thunk::InvokeThunk;

pub async fn dispatch_op(
    provider: &dyn DiagnosticsProvider,
    op: &str,
    args: JsonRpcValue,
) -> std::result::Result<JsonRpcValue, JsonRpcValue> {
    match op {
        DiagnosticsProviderSeam::DIAGNOSE => {
            let out = provider
                .diagnose(decode_args(op, args)?)
                .await
                .map_err(op_failed)?;
            encode_reply(&out)
        }
        other => Err(op_error(format!("unknown diagnostics op: {other}"))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Failing;

    impl DiagnosticsProvider for Failing {
        fn name(&self) -> &str {
            "diag-failing"
        }
        fn diagnose(&self, _a: DiagnoseArgs) -> BoxFuture<'_, Result<Vec<Finding>>> {
            Box::pin(async { Err(anyhow::anyhow!("boom")) })
        }
    }

    struct Reporting;

    impl DiagnosticsProvider for Reporting {
        fn name(&self) -> &str {
            "diag-reporting"
        }
        fn diagnose(&self, _a: DiagnoseArgs) -> BoxFuture<'_, Result<Vec<Finding>>> {
            Box::pin(async {
                let mut f = finding("write-denied", "share-a", Severity::Warn, "denied", "");
                f.remediation = Some(crate::Remediation::Automatic {
                    tool: "shares.patch".into(),
                    args: serde_json::json!({ "id": "share-a" }).into(),
                });
                Ok(vec![f])
            })
        }
    }

    #[tokio::test]
    async fn diagnose_stamps_the_source_and_reports_a_failing_provider() {
        register_provider(Arc::new(Reporting));
        register_provider(Arc::new(Failing));
        let reported = diagnose(DiagnoseArgs {
            provider: Some("diag-reporting".into()),
        })
        .await;
        assert_eq!(reported.len(), 1);
        assert_eq!(reported[0].source, "diag-reporting");
        assert!(matches!(
            reported[0].remediation,
            Some(crate::Remediation::Automatic { .. })
        ));
        let failed = diagnose(DiagnoseArgs {
            provider: Some("diag-failing".into()),
        })
        .await;
        assert_eq!(failed[0].kind, "provider-error");
        assert_eq!(failed[0].subject, "diag-failing");
        assert_eq!(failed[0].severity, Severity::Crit);
        assert!(deregister_provider("diag-reporting"));
        assert!(deregister_provider("diag-failing"));
    }
}
