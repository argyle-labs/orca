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
    eq,
    description = "What is wrong; one of the kinds its source declared."
)]
#[orca(transparent)]
pub struct FindingKind(pub String);

impl From<&str> for FindingKind {
    fn from(kind: &str) -> Self {
        Self(kind.to_owned())
    }
}

#[orca_macros::object(
    verbatim,
    description = "One diagnosed condition, deduplicated by `(source, kind, subject)`. Stored as an alert that resolves in place once the condition clears."
)]
pub struct Finding {
    #[orca(default)]
    pub source: String,
    pub kind: FindingKind,
    pub subject: String,
    pub severity: Severity,
    pub cause: String,
    #[orca(default)]
    pub detail: String,
    #[orca(
        default,
        description = "The ways out. An automatic one is applied by planning its tool and applying the plan with `activities.patch`."
    )]
    pub remediation: Vec<crate::Remediation>,
}

impl Finding {
    #[must_use]
    pub fn fix(mut self, remediation: impl Into<crate::Remediation>) -> Self {
        self.remediation.push(remediation.into());
        self
    }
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
    state(kinds: Vec<FindingKind> = binding_kinds),
)]
pub trait DiagnosticsProvider: Send + Sync {
    fn name(&self) -> &str;

    fn kinds(&self) -> Vec<FindingKind>;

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

    fn kinds(&self) -> Vec<FindingKind> {
        vec![self.name.into()]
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

#[cfg(feature = "in-process")]
fn binding_kinds(binding: &crate::seam::SeamBinding<'_>) -> Vec<FindingKind> {
    let declared = &binding.def.capabilities;
    declared.iter().cloned().map(FindingKind).collect()
}

#[must_use]
pub fn finding(
    kind: impl Into<FindingKind>,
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
        remediation: Vec::new(),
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
        let kinds = p.kinds();
        let found = match p.diagnose(args.clone()).await {
            Ok(found) => {
                let (declared, undeclared): (Vec<_>, Vec<_>) =
                    found.into_iter().partition(|f| kinds.contains(&f.kind));
                out.extend(undeclared.iter().map(|f| undeclared_kind(&source, &f.kind)));
                declared
            }
            Err(e) => vec![finding(
                "provider-error",
                &source,
                Severity::Crit,
                format!("Provider '{source}' failed to diagnose"),
                e.to_string(),
            )],
        };
        out.extend(found.into_iter().map(|f| Finding {
            source: source.clone(),
            ..f
        }));
    }
    out
}

fn undeclared_kind(provider: &str, kind: &FindingKind) -> Finding {
    let kind = &kind.0;
    tracing::warn!("diagnostics provider '{provider}' raised undeclared kind '{kind}'");
    Finding {
        source: "diagnostics".to_owned(),
        ..finding(
            "undeclared-kind",
            format!("{provider}:{kind}"),
            Severity::Warn,
            format!("Provider '{provider}' raised a kind it did not declare"),
            format!("Findings of kind '{kind}' are refused until it is declared."),
        )
        .fix(crate::ManualSteps::new("The plugin must declare the kind").step(
            "Declare the kind",
            format!("Add '{kind}' to the kinds() of the '{provider}' diagnostics provider and release the plugin."),
        ))
    }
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
        fn name(&self) -> &'static str {
            "diag-failing"
        }
        fn kinds(&self) -> Vec<FindingKind> {
            Vec::new()
        }
        fn diagnose(&self, _a: DiagnoseArgs) -> BoxFuture<'_, Result<Vec<Finding>>> {
            Box::pin(async { Err(anyhow::anyhow!("boom")) })
        }
    }

    struct Reporting;

    impl DiagnosticsProvider for Reporting {
        fn name(&self) -> &'static str {
            "diag-reporting"
        }
        fn kinds(&self) -> Vec<FindingKind> {
            vec!["write-denied".into()]
        }
        fn diagnose(&self, _a: DiagnoseArgs) -> BoxFuture<'_, Result<Vec<Finding>>> {
            Box::pin(async {
                let f = finding("write-denied", "share-a", Severity::Warn, "denied", "").fix(
                    crate::Remediation::Automatic {
                        tool: "shares.patch".into(),
                        args: serde_json::json!({ "id": "share-a" }).into(),
                    },
                );
                Ok(vec![f, finding("undeclared", "x", Severity::Warn, "", "")])
            })
        }
    }

    #[tokio::test]
    async fn diagnose_stamps_the_source_and_reports_a_failing_provider() {
        register_provider(Arc::new(Reporting));
        register_provider(Arc::new(Reporting));
        register_provider(Arc::new(Failing));
        let reported = diagnose(DiagnoseArgs {
            provider: Some("diag-reporting".into()),
        })
        .await;
        assert_eq!(reported.len(), 2);
        assert_eq!(reported[0].source, "diagnostics");
        assert_eq!(reported[0].kind.0, "undeclared-kind");
        assert_eq!(reported[0].subject, "diag-reporting:undeclared");
        assert_eq!(reported[0].severity, Severity::Warn);
        assert!(matches!(
            reported[0].remediation[..],
            [crate::Remediation::Manual(_)]
        ));
        let reported = &reported[1..];
        assert_eq!(reported[0].source, "diag-reporting");
        assert!(matches!(
            reported[0].remediation[..],
            [crate::Remediation::Automatic { .. }]
        ));
        let failed = diagnose(DiagnoseArgs {
            provider: Some("diag-failing".into()),
        })
        .await;
        assert_eq!(failed[0].kind.0, "provider-error");
        assert_eq!(failed[0].subject, "diag-failing");
        assert_eq!(failed[0].severity, Severity::Crit);
        assert!(deregister_provider("diag-reporting"));
        assert!(deregister_provider("diag-failing"));
    }
}
