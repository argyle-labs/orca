use std::path::Path;

use anyhow::{Result, bail};
use contract::ToolCtx;
use contract::api::Mutation;
use contract::guest_exec::{ExecOutput, ExecRequest, GuestRef, WriteFileRequest};
use contract::resource::SubResource;
use orca::tool_registry::resource::{PostArgs, SubPostTool};
use orca_inventory::workload::{Workload, WorkloadKey};
use utils::BoxFuture;

use crate::guest_exec_provider::PROVIDER_NAME;

const VM_PROVIDER_NAME: &str = "proxmox";

fn provider_for_kind(kind: Option<&str>) -> &'static str {
    match kind {
        Some("vm" | "qemu") => VM_PROVIDER_NAME,
        _ => PROVIDER_NAME,
    }
}

async fn kind_of(id: &str) -> Option<String> {
    unit_id_of(id).await.map(|u| u.kind)
}

async fn unit_id_of(id: &str) -> Option<contract::unit::UnitId> {
    contract::unit::all_units()
        .await
        .into_iter()
        .find(|u| u.id.id == id)
        .map(|u| u.id)
}

async fn resolve_scope(id: &str, given: Option<String>) -> Option<String> {
    if given.is_some() {
        return given;
    }
    scope_from_unit(unit_id_of(id).await.as_ref(), None)
}

fn scope_from_unit(unit: Option<&contract::unit::UnitId>, given: Option<&str>) -> Option<String> {
    if let Some(g) = given {
        return Some(g.to_owned());
    }
    unit.and_then(|u| u.manager_scope().1.map(str::to_owned))
}

fn short_host(name: &str) -> &str {
    name.split('.').next().unwrap_or(name)
}

fn remote_node<'a>(provider: &str, node: Option<&'a str>, local: &str) -> Option<&'a str> {
    node.filter(|n| {
        provider == PROVIDER_NAME
            && !n.is_empty()
            && !short_host(n).eq_ignore_ascii_case(short_host(local))
    })
}

async fn provider_for(id: &str) -> &'static str {
    provider_for_kind(kind_of(id).await.as_deref())
}

async fn guest_of(id: &str, scope: Option<String>, node: Option<String>) -> GuestRef {
    GuestRef {
        scope: resolve_scope(id, scope).await,
        node,
        id: id.to_owned(),
    }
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
    no_clone,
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

#[orca::object(plain, sub_of = "workloads/exec")]
#[derive(Debug, Clone, Copy)]
pub struct WorkloadExec;

impl SubResource for WorkloadExec {
    type Of = Workload;
    type Body = GuestExecBody;
    type Output = ExecOutput;
    const SENSITIVE: bool = true;
    const STEP_UP: bool = true;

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
            let provider = provider_for(&id).await;
            if let Some(node) = remote_node(
                provider,
                body.node.as_deref(),
                system::host_identity::hostname(),
            ) {
                let node = node.to_owned();
                return on_node::<Self>(&node, key, GuestExecBody { node: None, ..body }, ctx)
                    .await;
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
            let guest = guest_of(&id, body.scope, body.node).await;
            let req = ExecRequest {
                command: body.argv,
                timeout_ms: body.timeout_ms,
                ..Default::default()
            };
            Ok(Mutation::Applied {
                value: contract::guest_exec::exec(provider, guest, req).await?,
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
    no_clone,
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

#[orca::object(plain, sub_of = "workloads/packages")]
#[derive(Debug, Clone, Copy)]
pub struct WorkloadPackages;

impl SubResource for WorkloadPackages {
    type Of = Workload;
    type Body = GuestPackagesBody;
    type Output = GuestPackagesOutput;
    const SENSITIVE: bool = true;
    const STEP_UP: bool = true;

    fn reason(body: &GuestPackagesBody) -> Option<&str> {
        Some(&body.reason)
    }

    fn post(
        key: WorkloadKey,
        body: GuestPackagesBody,
        _ctx: &ToolCtx,
    ) -> BoxFuture<'_, Result<Mutation<GuestPackagesOutput>>> {
        Box::pin(async move {
            let id = key.id.to_string();
            let provider = provider_for(&id).await;
            let guest = guest_of(&id, body.scope, body.node).await;
            let mut found = Vec::with_capacity(PACKAGE_SOURCES.len());
            let mut truncated = false;
            for argv in PACKAGE_SOURCES {
                let req = ExecRequest {
                    command: argv.iter().map(ToString::to_string).collect(),
                    ..Default::default()
                };
                let out = contract::guest_exec::exec(provider, guest.clone(), req).await?;
                if out.timed_out || out.exit_code.is_none() {
                    bail!(
                        "reading `{}` in guest {} did not finish",
                        argv.join(" "),
                        guest.id
                    );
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

#[orca::object(
    args,
    no_clone,
    no_debug,
    no_default,
    description = "Write a file into a guest."
)]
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

#[orca::object(plain, sub_of = "workloads/files")]
#[derive(Debug, Clone, Copy)]
pub struct WorkloadFiles;

impl SubResource for WorkloadFiles {
    type Of = Workload;
    type Body = GuestWriteBody;
    type Output = contract::api::Singleton;
    const SENSITIVE: bool = true;
    const STEP_UP: bool = true;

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
            let provider = provider_for(&id).await;
            if let Some(node) = remote_node(
                provider,
                body.node.as_deref(),
                system::host_identity::hostname(),
            ) {
                let node = node.to_owned();
                return on_node::<Self>(&node, key, GuestWriteBody { node: None, ..body }, ctx)
                    .await;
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
            let guest = guest_of(&id, body.scope, body.node).await;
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

#[orca::object(plain, sub_of = "workloads/devices")]
#[derive(Debug, Clone, Copy)]
pub struct WorkloadDevices;

impl SubResource for WorkloadDevices {
    type Of = Workload;
    type Body = DeviceBody;
    type Output = contract::api::Singleton;
    const SENSITIVE: bool = true;
    const STEP_UP: bool = true;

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
            let vmid: u32 = id
                .parse()
                .map_err(|_| anyhow::anyhow!("workload `{id}` is not an LXC vmid"))?;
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
                bail!("{}", res.error);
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
