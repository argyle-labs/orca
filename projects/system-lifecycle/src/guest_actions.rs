use std::path::Path;

use anyhow::{Result, bail};
use container_runtime::RuntimeKind;
use contract::ToolCtx;
use contract::api::Mutation;
use contract::guest_exec::{ExecOutput, ExecRequest, GuestRef, WriteFileRequest};
use contract::plan::{ExecutionPlan, PlannedChange};
use contract::resource::{SubResource, SubResourceAudit, SubResourceDecl};
use orca::tool_registry::resource::{PostArgs, SubPostTool, SubResourceAuditStore};
use orca_inventory::workload::{ExecTarget, Workload, WorkloadKey, WorkloadKind};
use utils::BoxFuture;

use crate::guest_exec_provider::PROVIDER_NAME;

const VM_PROVIDER_NAME: &str = "proxmox";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum GuestBackend {
    Container(RuntimeKind),
    Guest(&'static str),
}

fn backend_of(kind: WorkloadKind) -> Result<GuestBackend> {
    Ok(match kind {
        WorkloadKind::Docker => GuestBackend::Container(RuntimeKind::Docker),
        WorkloadKind::Podman => GuestBackend::Container(RuntimeKind::Podman),
        WorkloadKind::Lxc => GuestBackend::Guest(PROVIDER_NAME),
        WorkloadKind::Vm => GuestBackend::Guest(VM_PROVIDER_NAME),
        WorkloadKind::Machine
        | WorkloadKind::Cloud
        | WorkloadKind::External
        | WorkloadKind::Runner
        | WorkloadKind::Agent
        | WorkloadKind::Unknown => {
            return Err(contract::OrcaError::invalid(format!(
                "a {kind:?} workload has no exec backend"
            ))
            .into());
        }
    })
}

fn short_host(name: &str) -> &str {
    name.split('.').next().unwrap_or(name)
}

fn is_local(host: &str, local: &str) -> bool {
    host.is_empty() || short_host(host).eq_ignore_ascii_case(short_host(local))
}

fn pinned_to(target: ExecTarget, node: Option<&str>) -> Result<ExecTarget> {
    if let Some(node) = node.filter(|n| !n.is_empty())
        && !short_host(node).eq_ignore_ascii_case(short_host(&target.host))
    {
        return Err(contract::OrcaError::forbidden(format!(
            "node `{node}` is not where this workload runs (`{}`)",
            target.host
        ))
        .into());
    }
    Ok(target)
}

async fn target_of(id: &str, node: Option<&str>) -> Result<ExecTarget> {
    pinned_to(orca_inventory::workload::exec_target(id).await?, node)
}

fn audit_exec(audit: SubResourceAudit) -> BoxFuture<'static, Result<()>> {
    Box::pin(async move {
        let target = orca_inventory::workload::exec_target(&audit.id).await.ok();
        tracing::info!(
            target: "audit",
            tool = %audit.tool,
            workload = %audit.id,
            host = target.as_ref().map_or("", |t| t.host.as_str()),
            native_id = target.as_ref().map_or("", |t| t.native_id.as_str()),
            actor = %audit.actor,
            reason = %audit.reason,
            outcome = audit.outcome.as_str(),
            at_ms = audit.at_ms,
            "workload action"
        );
        Ok(())
    })
}

inventory::submit! {
    SubResourceAuditStore { tool: WorkloadExec::TOOL.name, record: audit_exec }
}

inventory::submit! {
    SubResourceAuditStore { tool: WorkloadPackages::TOOL.name, record: audit_exec }
}

inventory::submit! {
    SubResourceAuditStore { tool: WorkloadFiles::TOOL.name, record: audit_exec }
}

inventory::submit! {
    SubResourceAuditStore { tool: WorkloadDevices::TOOL.name, record: audit_exec }
}

const IN_GUEST_KILL_GRACE_MS: u64 = 5_000;

fn killed_at_deadline(command: Vec<String>, timeout_ms: u64) -> Vec<String> {
    let secs = timeout_ms.div_ceil(1000).max(1);
    [
        "timeout".to_owned(),
        "-s".to_owned(),
        "KILL".to_owned(),
        secs.to_string(),
    ]
    .into_iter()
    .chain(command)
    .collect()
}

const KILLED_BY_TIMEOUT: [i64; 2] = [124, 137];

fn remote_host(target: &ExecTarget) -> Option<String> {
    (!is_local(&target.host, system::host_identity::hostname())).then(|| target.host.clone())
}

fn guest_ref(target: &ExecTarget, scope: Option<String>) -> GuestRef {
    let instance = Some(target.provider_instance.clone()).filter(|i| !i.is_empty());
    GuestRef {
        scope: scope.or(instance),
        node: Some(target.host.clone()),
        id: target.native_id.clone(),
    }
}

async fn container_exec(runtime: RuntimeKind, id: &str, req: ExecRequest) -> Result<ExecOutput> {
    let adapter = containers::registered_adapters()
        .into_iter()
        .find(|a| a.kind() == runtime)
        .ok_or_else(|| {
            contract::OrcaError::unavailable(format!(
                "no {} runtime is registered on this system",
                runtime.as_str()
            ))
        })?;
    let timeout = std::time::Duration::from_millis(req.timeout_ms());
    match tokio::time::timeout(timeout, adapter.exec(id, &req.command, None)).await {
        Ok(out) => {
            let out = out?;
            Ok(ExecOutput {
                exit_code: out.exit_code,
                stdout: out.stdout,
                stderr: out.stderr,
                ..Default::default()
            })
        }
        Err(_) => Ok(ExecOutput {
            timed_out: true,
            ..Default::default()
        }),
    }
}

fn in_guest_deadline(req: ExecRequest) -> ExecRequest {
    let timeout_ms = req.timeout_ms();
    ExecRequest {
        command: killed_at_deadline(req.command, timeout_ms),
        timeout_ms: Some(timeout_ms + IN_GUEST_KILL_GRACE_MS),
        ..req
    }
}

fn killed_in_guest(out: ExecOutput) -> ExecOutput {
    if out
        .exit_code
        .is_some_and(|c| KILLED_BY_TIMEOUT.contains(&c))
    {
        return ExecOutput {
            timed_out: true,
            exit_code: None,
            ..out
        };
    }
    out
}

async fn run(target: &ExecTarget, scope: Option<String>, req: ExecRequest) -> Result<ExecOutput> {
    let req = in_guest_deadline(req);
    let out = match backend_of(target.kind)? {
        GuestBackend::Container(runtime) => container_exec(runtime, &target.native_id, req).await?,
        GuestBackend::Guest(provider) => {
            contract::guest_exec::exec(provider, guest_ref(target, scope), req).await?
        }
    };
    Ok(killed_in_guest(out))
}

async fn on_node<S>(
    node: &str,
    key: WorkloadKey,
    body: S::Body,
    ctx: &ToolCtx,
) -> Result<Mutation<S::Output>>
where
    S: SubResource<Of = Workload>,
    S::Body: serde::Serialize,
{
    dispatch::cli::exec_remote::<SubPostTool<S>>(node, PostArgs { key, body }, ctx).await
}

#[orca::object(
    args,
    no_default,
    description = "Run an allowlisted command inside a guest."
)]
pub struct GuestExecBody {
    #[arg(long)]
    #[orca(description = "Why the command runs; kept in the audit log.")]
    pub reason: String,
    #[arg(long = "arg", value_name = "ARG")]
    #[orca(description = "Command and args; `argv[0]` must be on the lxc-exec allowlist.")]
    pub argv: Vec<String>,
    #[arg(long)]
    #[orca(optional)]
    pub timeout_ms: Option<u64>,
    #[arg(long)]
    #[orca(
        optional,
        description = "PVE endpoint the guest lives in; only a VM needs it."
    )]
    pub scope: Option<String>,
    #[arg(long)]
    #[orca(
        optional,
        description = "PVE node; for an LXC the orca member of that name runs it."
    )]
    pub node: Option<String>,
}

#[orca::object(plain, sub_of = "workloads/exec", step_up, on_system)]
#[derive(Debug, Clone, Copy)]
pub struct WorkloadExec;

impl SubResource for WorkloadExec {
    type Of = Workload;
    type Body = GuestExecBody;
    type Output = ExecOutput;
    const SENSITIVE: bool = true;
    const REVEALS: bool = false;

    fn reason(body: &GuestExecBody) -> Option<&str> {
        Some(&body.reason)
    }

    fn post(
        key: WorkloadKey,
        body: GuestExecBody,
        ctx: &ToolCtx,
    ) -> BoxFuture<'_, Result<Mutation<ExecOutput>>> {
        Box::pin(async move {
            let id = key.id.to_string();
            let target = target_of(&id, body.node.as_deref()).await?;
            if let Some(host) = remote_host(&target) {
                let body = GuestExecBody {
                    node: Some(host.clone()),
                    ..body
                };
                return on_node::<Self>(&host, key, body, ctx).await;
            }
            if ctx.dry_run() {
                return Ok(Mutation::planned(
                    Self::TOOL.name,
                    "workloads",
                    &id,
                    format!("`{}` would run in {id}", body.argv.join(" ")),
                    "create",
                ));
            }
            let req = ExecRequest {
                command: body.argv,
                timeout_ms: body.timeout_ms,
                ..Default::default()
            };
            Ok(Mutation::Applied {
                value: run(&target, body.scope, req).await?,
            })
        })
    }
}

const PACKAGE_SOURCES: &[&[&str]] = &[
    &["cat", "/etc/os-release"],
    &["cat", "/var/lib/dpkg/status"],
    &["cat", "/lib/apk/db/installed"],
    &["rpm", "-qa", "--qf", crate::lxc_exec::RPM_QA_FORMAT],
];

#[orca::object(eq, default)]
pub struct GuestPackagesOutput {
    pub os_release: Option<String>,
    pub dpkg_status: Option<String>,
    pub apk_installed: Option<String>,
    pub rpm_packages: Option<String>,
    pub truncated: bool,
}

#[orca::object(
    args,
    no_default,
    description = "Read a guest's OS release and package databases."
)]
pub struct GuestPackagesBody {
    #[arg(long)]
    #[orca(description = "Why the guest is read; kept in the audit log.")]
    pub reason: String,
    #[arg(long)]
    #[orca(optional)]
    pub scope: Option<String>,
    #[arg(long)]
    #[orca(optional)]
    pub node: Option<String>,
}

#[orca::object(plain, sub_of = "workloads/packages", step_up, on_system)]
#[derive(Debug, Clone, Copy)]
pub struct WorkloadPackages;

impl SubResource for WorkloadPackages {
    type Of = Workload;
    type Body = GuestPackagesBody;
    type Output = GuestPackagesOutput;
    const SENSITIVE: bool = true;
    const REVEALS: bool = false;

    fn reason(body: &GuestPackagesBody) -> Option<&str> {
        Some(&body.reason)
    }

    fn post(
        key: WorkloadKey,
        body: GuestPackagesBody,
        ctx: &ToolCtx,
    ) -> BoxFuture<'_, Result<Mutation<GuestPackagesOutput>>> {
        Box::pin(async move {
            let id = key.id.to_string();
            let target = target_of(&id, body.node.as_deref()).await?;
            if let Some(host) = remote_host(&target) {
                let body = GuestPackagesBody {
                    node: Some(host.clone()),
                    ..body
                };
                return on_node::<Self>(&host, key, body, ctx).await;
            }
            if ctx.dry_run() {
                return Ok(Mutation::planned(
                    Self::TOOL.name,
                    "workloads",
                    &id,
                    format!("the packages installed in `{id}` would be listed"),
                    "read",
                ));
            }
            let mut found = Vec::with_capacity(PACKAGE_SOURCES.len());
            let mut truncated = false;
            for argv in PACKAGE_SOURCES {
                let req = ExecRequest {
                    command: argv.iter().map(ToString::to_string).collect(),
                    ..Default::default()
                };
                let out = run(&target, body.scope.clone(), req).await?;
                if out.timed_out || out.exit_code.is_none() {
                    bail!("reading `{}` in {id} did not finish", argv.join(" "));
                }
                truncated |= out.exit_code == Some(0) && out.truncated.stdout;
                found.push((out.exit_code == Some(0)).then_some(out.stdout));
            }
            let mut found = found.into_iter();
            let mut next = || found.next().flatten();
            Ok(Mutation::Applied {
                value: GuestPackagesOutput {
                    os_release: next(),
                    dpkg_status: next(),
                    apk_installed: next(),
                    rpm_packages: next(),
                    truncated,
                },
            })
        })
    }
}

#[orca::object(args, no_debug, no_default, description = "Write a file into a guest.")]
pub struct GuestWriteBody {
    #[arg(long)]
    #[orca(description = "Why the file is written; kept in the audit log.")]
    pub reason: String,
    #[arg(long)]
    #[orca(description = "Absolute destination path inside the guest.")]
    pub path: String,
    #[arg(long)]
    pub contents: String,
    #[arg(long)]
    #[orca(optional, description = "POSIX mode as octal, e.g. `0640`.")]
    pub mode: Option<String>,
    #[arg(long)]
    #[orca(optional, description = "`user` or `user:group`.")]
    pub owner: Option<String>,
    #[arg(long)]
    #[orca(optional)]
    pub scope: Option<String>,
    #[arg(long)]
    #[orca(optional)]
    pub node: Option<String>,
    #[arg(long)]
    #[orca(description = "Push bytes that do not parse as the path's format; logged at WARN.")]
    pub allow_unparseable: bool,
}

impl std::fmt::Debug for GuestWriteBody {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GuestWriteBody")
            .field("path", &self.path)
            .field("contents", &format!("<{} bytes>", self.contents.len()))
            .field("node", &self.node)
            .finish_non_exhaustive()
    }
}

fn check_contents_parse(path: &str, contents: &[u8], allow_unparseable: bool) -> Result<()> {
    if let Some(overridden) =
        files::config_format::guard(Path::new(path), contents, allow_unparseable)?
    {
        tracing::warn!(
            path,
            error = %overridden,
            "guest.write_file forced past config validation"
        );
    }
    Ok(())
}

#[orca::object(plain, sub_of = "workloads/files", step_up, on_system)]
#[derive(Debug, Clone, Copy)]
pub struct WorkloadFiles;

impl SubResource for WorkloadFiles {
    type Of = Workload;
    type Body = GuestWriteBody;
    type Output = contract::api::Singleton;
    const SENSITIVE: bool = true;
    const REVEALS: bool = false;

    fn reason(body: &GuestWriteBody) -> Option<&str> {
        Some(&body.reason)
    }

    fn post(
        key: WorkloadKey,
        body: GuestWriteBody,
        ctx: &ToolCtx,
    ) -> BoxFuture<'_, Result<Mutation<contract::api::Singleton>>> {
        Box::pin(async move {
            check_contents_parse(&body.path, body.contents.as_bytes(), body.allow_unparseable)?;
            let id = key.id.to_string();
            let target = target_of(&id, body.node.as_deref()).await?;
            let GuestBackend::Guest(provider) = backend_of(target.kind)? else {
                bail!("{id} is a container; files are written into guests only");
            };
            if let Some(host) = remote_host(&target) {
                let body = GuestWriteBody {
                    node: Some(host.clone()),
                    ..body
                };
                return on_node::<Self>(&host, key, body, ctx).await;
            }
            if ctx.dry_run() {
                return Ok(Mutation::planned(
                    Self::TOOL.name,
                    "workloads",
                    &id,
                    format!("`{}` would be written in {id}", body.path),
                    "create",
                ));
            }
            let guest = guest_ref(&target, body.scope);
            let req = WriteFileRequest {
                path: body.path,
                contents: body.contents.into_bytes(),
                mode: body.mode,
                owner: body.owner,
            };
            contract::guest_exec::write_file(provider, guest, req).await?;
            Ok(Mutation::Applied {
                value: contract::api::Singleton {},
            })
        })
    }
}

#[orca::object(
    args,
    no_default,
    description = "Bind a host device into an LXC guest."
)]
pub struct DeviceBody {
    #[arg(long)]
    #[orca(description = "Why the device is bound; kept in the audit log.")]
    pub reason: String,
    #[arg(long)]
    #[orca(description = "The host device; it must be on the passthrough allowlist.")]
    pub dev_path: String,
}

#[orca::object(plain, sub_of = "workloads/devices", step_up, on_system)]
#[derive(Debug, Clone, Copy)]
pub struct WorkloadDevices;

impl SubResource for WorkloadDevices {
    type Of = Workload;
    type Body = DeviceBody;
    type Output = contract::api::Singleton;
    const SENSITIVE: bool = true;
    const REVEALS: bool = false;

    fn reason(body: &DeviceBody) -> Option<&str> {
        Some(&body.reason)
    }

    fn post(
        key: WorkloadKey,
        body: DeviceBody,
        ctx: &ToolCtx,
    ) -> BoxFuture<'_, Result<Mutation<contract::api::Singleton>>> {
        Box::pin(async move {
            let id = key.id.to_string();
            let vmid: u32 = id.parse().map_err(|_| {
                contract::OrcaError::invalid_field(
                    "id",
                    format!("workload `{id}` is not an LXC vmid"),
                )
            })?;
            if ctx.dry_run() {
                return Ok(Mutation::planned(
                    Self::TOOL.name,
                    "workloads",
                    &id,
                    format!("{} would be bound into {id}", body.dev_path),
                    "create",
                ));
            }
            let op = crate::lxc_dev::LxcDevPassthroughOp {
                vmid,
                dev_path: body.dev_path,
            };
            let res = crate::lxc_dev::run_privileged_dev_passthrough(&op).await;
            if !res.ok {
                return Err(
                    contract::OrcaError::reported(res.error, "lxc device passthrough").into(),
                );
            }
            Ok(Mutation::Applied {
                value: contract::api::Singleton {},
            })
        })
    }
}

#[orca::object(args, default, description = "Reconcile this system's containers.")]
pub struct ReconcileBody {
    #[arg(long)]
    #[orca(
        optional,
        description = "Only this runtime: `docker`, `lxc`, `podman` or `nspawn`."
    )]
    pub runtime: Option<String>,
}

#[orca::object(plain, sub_of = "workloads/reconcile")]
#[derive(Debug, Clone, Copy)]
pub struct WorkloadReconcile;

impl SubResource for WorkloadReconcile {
    type Of = Workload;
    type Body = ReconcileBody;
    type Output = containers::reconciler::ReconcileOutput;

    fn preview(report: &containers::reconciler::ReconcileOutput) -> Option<ExecutionPlan> {
        let changes: Vec<PlannedChange> = report
            .rows
            .iter()
            .filter(|row| row.action == containers::reconciler::ReconcileAction::Started)
            .map(|row| PlannedChange::new(format!("workloads/{}/{}", row.host, row.name), "start"))
            .collect();
        Some(
            ExecutionPlan::generic(Self::TOOL.name, contract::JsonAny::default()).detailed(
                format!("{} containers would be started", changes.len()),
                changes,
            ),
        )
    }

    fn post(
        _key: WorkloadKey,
        body: ReconcileBody,
        ctx: &ToolCtx,
    ) -> BoxFuture<'_, Result<Mutation<containers::reconciler::ReconcileOutput>>> {
        Box::pin(async move {
            let adapters = containers::registered_adapters()
                .into_iter()
                .filter(|a| {
                    body.runtime
                        .as_deref()
                        .is_none_or(|r| a.kind().as_str() == r)
                })
                .collect();
            let probe = containers::reconciler::RealMountProbe;
            let breaker_store = containers::reconciler::default_breaker_store();
            let value = containers::reconciler::reconcile(containers::reconciler::ReconcileInput {
                adapters,
                probe: &probe,
                dispatcher: None,
                breaker_store: breaker_store.as_ref(),
                dry_run: ctx.dry_run(),
            })
            .await;
            Ok(Mutation::Applied { value })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn target(kind: WorkloadKind, host: &str) -> ExecTarget {
        ExecTarget {
            kind,
            native_id: "112".into(),
            provider_instance: "thor".into(),
            host: host.into(),
        }
    }

    #[test]
    fn every_runnable_workload_kind_has_an_exec_backend() {
        assert_eq!(
            backend_of(WorkloadKind::Docker).ok(),
            Some(GuestBackend::Container(RuntimeKind::Docker))
        );
        assert_eq!(
            backend_of(WorkloadKind::Podman).ok(),
            Some(GuestBackend::Container(RuntimeKind::Podman))
        );
        assert_eq!(
            backend_of(WorkloadKind::Lxc).ok(),
            Some(GuestBackend::Guest(PROVIDER_NAME))
        );
        assert_eq!(
            backend_of(WorkloadKind::Vm).ok(),
            Some(GuestBackend::Guest(VM_PROVIDER_NAME))
        );
        assert!(backend_of(WorkloadKind::Machine).is_err());
        assert!(backend_of(WorkloadKind::Unknown).is_err());
    }

    #[test]
    fn a_node_other_than_the_inventory_host_is_refused() {
        assert!(pinned_to(target(WorkloadKind::Lxc, "thor"), Some("freyr")).is_err());
        let pinned = pinned_to(target(WorkloadKind::Lxc, "thor.lan"), Some("THOR")).unwrap();
        assert_eq!(pinned.host, "thor.lan");
        assert_eq!(
            pinned_to(target(WorkloadKind::Lxc, "thor"), None)
                .unwrap()
                .host,
            "thor"
        );
        assert_eq!(
            pinned_to(target(WorkloadKind::Lxc, "thor"), Some(""))
                .unwrap()
                .host,
            "thor"
        );
    }

    #[test]
    fn a_container_command_is_killed_in_place_at_its_deadline() {
        assert_eq!(
            killed_at_deadline(vec!["sleep".into(), "99".into()], 1_500),
            ["timeout", "-s", "KILL", "2", "sleep", "99"]
        );
        assert_eq!(killed_at_deadline(vec!["true".into()], 0)[3], "1");
    }

    #[test]
    fn every_backend_runs_under_an_in_guest_deadline_with_grace() {
        let req = in_guest_deadline(ExecRequest {
            command: vec!["ls".into()],
            timeout_ms: Some(10_000),
            ..Default::default()
        });
        assert_eq!(req.command, ["timeout", "-s", "KILL", "10", "ls"]);
        assert_eq!(req.timeout_ms, Some(10_000 + IN_GUEST_KILL_GRACE_MS));
    }

    #[test]
    fn a_deadline_kill_reads_as_a_timeout() {
        for code in KILLED_BY_TIMEOUT {
            let out = killed_in_guest(ExecOutput {
                exit_code: Some(code),
                ..Default::default()
            });
            assert!(out.timed_out && out.exit_code.is_none());
        }
        let ok = killed_in_guest(ExecOutput {
            exit_code: Some(0),
            ..Default::default()
        });
        assert!(!ok.timed_out);
    }

    #[test]
    fn every_sensitive_workload_action_has_an_audit_store() {
        for tool in [
            WorkloadExec::TOOL.name,
            WorkloadPackages::TOOL.name,
            WorkloadFiles::TOOL.name,
            WorkloadDevices::TOOL.name,
        ] {
            assert!(
                inventory::iter::<SubResourceAuditStore>
                    .into_iter()
                    .any(|s| s.tool == tool),
                "{tool}"
            );
        }
    }

    #[test]
    fn a_workload_on_another_host_is_remote() {
        assert!(is_local("thor.lan", "THOR"));
        assert!(is_local("", "thor"));
        assert!(!is_local("freyr", "thor"));
    }

    #[test]
    fn the_guest_ref_carries_the_native_id_and_host() {
        let guest = guest_ref(&target(WorkloadKind::Lxc, "thor"), None);
        assert_eq!(guest.id, "112");
        assert_eq!(guest.node.as_deref(), Some("thor"));
        assert_eq!(guest.scope.as_deref(), Some("thor"));
        let scoped = guest_ref(&target(WorkloadKind::Vm, "thor"), Some("cluster-a".into()));
        assert_eq!(scoped.scope.as_deref(), Some("cluster-a"));
    }

    #[test]
    fn every_workload_action_admits_an_admin() {
        const {
            assert!(!<WorkloadExec as SubResource>::REVEALS);
            assert!(!<WorkloadPackages as SubResource>::REVEALS);
            assert!(!<WorkloadFiles as SubResource>::REVEALS);
            assert!(!<WorkloadDevices as SubResource>::REVEALS);
        };
        assert_eq!(<WorkloadExec as SubResource>::REQUIRED_ROLE, "admin");
    }
}
