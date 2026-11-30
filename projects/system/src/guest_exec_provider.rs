//! Core-owned `guest_exec` provider backed by orca's privileged LXC seam.
//!
//! This is the in-tree counterpart to the plugin-loaded [`contract::guest_exec`]
//! providers: rather than a subprocess plugin, core registers a `"proxmox-lxc"`
//! provider at daemon startup that routes an [`ExecRequest`] straight to the
//! existing `orca admin lxc-exec` seam (via [`crate::lxc_exec::run_privileged_lxc`]).
//! The exec surface stays allowlisted by that seam — a request whose `argv[0]`
//! is not on [`crate::lxc_exec::ALLOWED_COMMANDS`] is refused root-side.
//!
//! `write_file` routes through the dedicated `orca admin lxc-push` seam, which
//! writes inside the CT as CT root — deliberately NOT the exec allowlist.
//!
//! The name is `"proxmox-lxc"`, NOT `"proxmox"`: the proxmox plugin registers a
//! *different* transport (QEMU guest agent, VM-only) under `"proxmox"`, and the
//! registry replaces by name — sharing one name silently swaps transports.

use std::path::Path;
use std::sync::Arc;

use anyhow::{Context, Result, bail};
use contract::guest_exec::{
    ExecOutput, ExecRequest, GuestExec, GuestRef, WriteFileRequest, register_provider,
};
use contract::{BoxFuture, ToolCtx};
use derive::orca_tool;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::authorized_keys::{self, AuthorizeOutcome, KeyTarget, RunOut};
use crate::lxc_exec::{
    LxcExecOp, LxcExecResult, LxcPushOp, run_privileged_lxc, run_privileged_lxc_push,
};

/// Registry name of this provider. Must stay distinct from the proxmox plugin's
/// `"proxmox"` VM/guest-agent backend — see the module docs.
pub const PROVIDER_NAME: &str = "proxmox-lxc";

/// Registry name of the proxmox plugin's QEMU-guest-agent backend (VM-only).
/// Named here only so [`provider_for_kind`] can route VMs to it.
const VM_PROVIDER_NAME: &str = "proxmox";

/// A [`GuestExec`] whose `exec` runs inside a Proxmox LXC through the scoped
/// `orca admin lxc-exec` sudoers seam. LXC-only: the VM/guest-agent path is the
/// proxmox plugin's `"proxmox"` provider; the trait shape is transport-agnostic.
struct ProxmoxGuestExec;

/// Map a unit `kind` to the guest-exec provider whose transport can reach it.
/// Unknown/absent kinds fall back to the in-tree LXC backend: it is always
/// present, so the caller gets a legible failure instead of "no such provider".
fn provider_for_kind(kind: Option<&str>) -> &'static str {
    match kind {
        Some("vm") | Some("qemu") => VM_PROVIDER_NAME,
        _ => PROVIDER_NAME,
    }
}

/// Resolve a guest id to its provider by asking the unit registry what kind of
/// unit it is. Best-effort: with no unit provider loaded (or an unknown id) this
/// yields `None` and the caller falls back to the in-tree LXC backend.
async fn kind_of(id: &str) -> Option<String> {
    unit_id_of(id).await.map(|u| u.kind)
}

/// The registry's `UnitId` for a guest id, if it knows one.
async fn unit_id_of(id: &str) -> Option<contract::unit::UnitId> {
    contract::unit::all_units()
        .await
        .into_iter()
        .find(|u| u.id.id == id)
        .map(|u| u.id)
}

/// Fill in the PVE `scope` the VM backend needs when the caller did not give one.
///
/// The caller addresses a guest by id and orca resolves where it lives — that is
/// the whole addressing rule ([[no-peer-concept-in-cli-address-by-id-route-internally]]).
/// Requiring the operator to also know the PVE endpoint broke it: `guest.exec`
/// answered `scope (PVE endpoint) is required for the proxmox backend`, and
/// diagnosing a guest meant `ssh` + `pct exec` by hand (#563).
///
/// The registry already knows — it stores the manager as `proxmox@<scope>`, and
/// the same lookup that picks the backend can read the scope off it. An explicit
/// `scope` still wins, so an operator can override a stale registry.
async fn resolve_scope(id: &str, given: Option<String>) -> Option<String> {
    if given.is_some() {
        return given;
    }
    scope_from_unit(unit_id_of(id).await.as_ref(), None)
}

/// Pure half of [`resolve_scope`], so the precedence is testable without a
/// registry: an explicit scope wins, otherwise the unit's `manager@scope`
/// supplies it, otherwise there is none to give.
fn scope_from_unit(unit: Option<&contract::unit::UnitId>, given: Option<&str>) -> Option<String> {
    if let Some(g) = given {
        return Some(g.to_string());
    }
    unit.and_then(|u| u.manager_scope().1.map(str::to_string))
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

/// Route a guest id to the guest-exec provider that can actually reach it.
async fn provider_for(id: &str) -> &'static str {
    provider_for_kind(kind_of(id).await.as_deref())
}

/// Build the privileged LXC op from a transport-agnostic request. The guest's
/// `id` is the LXC vmid (numeric); `req.command` is the argv the seam validates
/// against its allowlist. Pure so the mapping is unit-testable without a seam.
fn op_from(guest: &GuestRef, req: &ExecRequest) -> Result<LxcExecOp> {
    let vmid: u32 = guest
        .id
        .parse()
        .with_context(|| format!("guest id '{}' is not a numeric LXC vmid", guest.id))?;
    Ok(LxcExecOp {
        vmid,
        argv: req.command.clone(),
    })
}

/// Build the privileged LXC push op from a transport-agnostic write request. The
/// guest's `id` is the LXC vmid (numeric); `path`/`mode`/`owner` pass through to
/// the root `lxc-push` executor. Pure so the mapping is unit-testable.
fn push_op_from(guest: &GuestRef, req: WriteFileRequest) -> Result<LxcPushOp> {
    let vmid: u32 = guest
        .id
        .parse()
        .with_context(|| format!("guest id '{}' is not a numeric LXC vmid", guest.id))?;
    Ok(LxcPushOp {
        vmid,
        path: req.path,
        contents: req.contents,
        mode: req.mode,
        owner: req.owner,
        parent_mode: req.parent_mode,
        authorize_key_for: None,
    })
}

/// Map the seam's result into the trait's [`ExecOutput`]. `timed_out` reflects the
/// caller-side deadline elapsing (the seam itself has its own hard cap).
fn output_from(res: LxcExecResult) -> ExecOutput {
    ExecOutput {
        exit_code: res.exit_code.map(i64::from),
        signal: None,
        stdout: res.stdout,
        stderr: res.stderr,
        timed_out: false,
        stdout_truncated: res.stdout_truncated,
        stderr_truncated: res.stderr_truncated,
    }
}

impl GuestExec for ProxmoxGuestExec {
    fn name(&self) -> &str {
        PROVIDER_NAME
    }

    fn exec(&self, guest: GuestRef, req: ExecRequest) -> BoxFuture<'_, Result<ExecOutput>> {
        Box::pin(async move {
            let op = op_from(&guest, &req)?;
            let timeout = std::time::Duration::from_millis(req.timeout_ms());
            match tokio::time::timeout(timeout, run_privileged_lxc(&op)).await {
                Ok(res) => {
                    // A seam-level failure (validation/spawn) carries no exit code;
                    // surface it as an error rather than an empty success.
                    if !res.error.is_empty() && res.exit_code.is_none() {
                        bail!("{}", res.error);
                    }
                    Ok(output_from(res))
                }
                Err(_) => Ok(ExecOutput {
                    timed_out: true,
                    ..Default::default()
                }),
            }
        })
    }

    fn write_file(&self, guest: GuestRef, req: WriteFileRequest) -> BoxFuture<'_, Result<()>> {
        Box::pin(async move {
            let op = push_op_from(&guest, req)?;
            let res = run_privileged_lxc_push(&op).await;
            if !res.ok {
                bail!("{}", res.error);
            }
            Ok(())
        })
    }
}

// ── Tool surface ──────────────────────────────────────────────────────────────

#[derive(clap::Args, Serialize, Deserialize, JsonSchema, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct GuestExecArgs {
    /// Target guest id (a Proxmox vmid — LXC or VM; the backend is chosen from
    /// the unit registry's kind for this id).
    #[arg(long)]
    pub id: String,
    /// Command + args to run inside the guest. `argv[0]` must be on the
    /// lxc-exec allowlist or the seam refuses it.
    #[arg(long = "arg", value_name = "ARG")]
    pub argv: Vec<String>,
    /// Overall deadline in milliseconds. Omit for the provider default.
    #[arg(long)]
    pub timeout_ms: Option<u64>,
    /// PVE endpoint the guest lives in. Only the VM/guest-agent backend needs it.
    #[arg(long)]
    pub scope: Option<String>,
    /// PVE node within the scope. For an LXC, the orca member of that name runs
    /// the request; omitted, this host does.
    #[arg(long)]
    pub node: Option<String>,
}

/// [MUTATES STATE] Run an allowlisted command inside a guest, returning its captured
/// stdout/stderr/exit code. Routes to the LXC seam or the VM guest-agent backend
/// by the guest's kind. Admin-only and side-effecting — mirrors the `orca admin
/// lxc-exec` privilege boundary.
#[orca_tool(domain = "guest", verb = "exec", role = "admin")]
async fn guest_exec_run(args: GuestExecArgs, ctx: &ToolCtx) -> Result<ExecOutput> {
    let provider = provider_for(&args.id).await;
    if let Some(node) = remote_node(
        provider,
        args.node.as_deref(),
        crate::host_identity::hostname(),
    ) {
        let node = node.to_string();
        let local = GuestExecArgs { node: None, ..args };
        return dispatch::cli::exec_remote::<GuestExecRun>(&node, local, ctx).await;
    }
    let scope = resolve_scope(&args.id, args.scope).await;
    let guest = GuestRef {
        scope,
        node: args.node,
        id: args.id,
    };
    let req = ExecRequest {
        command: args.argv,
        timeout_ms: args.timeout_ms,
        ..Default::default()
    };
    contract::guest_exec::exec(provider, guest, req).await
}

const PACKAGE_SOURCES: &[&[&str]] = &[
    &["cat", "/etc/os-release"],
    &["cat", "/var/lib/dpkg/status"],
    &["cat", "/lib/apk/db/installed"],
    &["rpm", "-qa", "--qf", crate::lxc_exec::RPM_QA_FORMAT],
];

#[derive(clap::Args, Serialize, Deserialize, JsonSchema, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct GuestReadPackagesArgs {
    /// Target guest id (a Proxmox vmid — LXC or VM).
    #[arg(long)]
    pub id: String,
    /// PVE endpoint the guest lives in. Only the VM/guest-agent backend needs it.
    #[arg(long)]
    pub scope: Option<String>,
    /// PVE node within the scope. Only the VM/guest-agent backend needs it.
    #[arg(long)]
    pub node: Option<String>,
}

#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, Default, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct GuestPackagesOutput {
    pub os_release: Option<String>,
    pub dpkg_status: Option<String>,
    pub apk_installed: Option<String>,
    pub rpm_packages: Option<String>,
    pub truncated: bool,
}

/// Read a guest's OS release and installed-package databases through a fixed command set.
#[orca_tool(
    domain = "guest",
    verb = "read_packages",
    role = "admin",
    execute_gated = false,
    tool_callable = true
)]
async fn guest_read_packages(
    args: GuestReadPackagesArgs,
    _ctx: &ToolCtx,
) -> Result<GuestPackagesOutput> {
    let provider = provider_for(&args.id).await;
    let scope = resolve_scope(&args.id, args.scope).await;
    let guest = GuestRef {
        scope,
        node: args.node,
        id: args.id,
    };
    let mut found = Vec::with_capacity(PACKAGE_SOURCES.len());
    let mut truncated = false;
    for argv in PACKAGE_SOURCES {
        let req = ExecRequest {
            command: argv.iter().map(|a| a.to_string()).collect(),
            ..Default::default()
        };
        let out = contract::guest_exec::exec(provider, guest.clone(), req).await?;
        if out.timed_out || out.exit_code.is_none() {
            bail!(
                "reading `{}` in guest {} {}",
                argv.join(" "),
                guest.id,
                if out.timed_out {
                    "timed out"
                } else {
                    "was killed before exiting"
                }
            );
        }
        truncated |= out.exit_code == Some(0) && out.stdout_truncated;
        found.push((out.exit_code == Some(0)).then_some(out.stdout));
    }
    let mut found = found.into_iter();
    let mut next = || found.next().flatten();
    Ok(GuestPackagesOutput {
        os_release: next(),
        dpkg_status: next(),
        apk_installed: next(),
        rpm_packages: next(),
        truncated,
    })
}

#[derive(clap::Args, Serialize, Deserialize, JsonSchema, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct GuestWriteFileArgs {
    /// Target guest id (a Proxmox vmid — LXC or VM; the backend is chosen from
    /// the unit registry's kind for this id).
    #[arg(long)]
    pub id: String,
    /// Absolute destination path inside the guest.
    #[arg(long)]
    pub path: String,
    /// File contents. Slice-2 CLI surface takes UTF-8 text mapped to bytes; a
    /// future slice can add a base64/`@file` form for binary/secret payloads.
    #[arg(long)]
    pub contents: String,
    /// POSIX mode as an octal string (e.g. `0640`). Omit for the guest default.
    #[arg(long)]
    pub mode: Option<String>,
    /// Owner as `user` or `user:group`. Omit for the guest default.
    #[arg(long)]
    pub owner: Option<String>,
    /// Octal mode for creating a missing parent directory (e.g. `0700`). Omitted,
    /// a missing parent is an error.
    #[arg(long)]
    pub parent_mode: Option<String>,
    /// PVE endpoint the guest lives in. Only the VM/guest-agent backend needs it.
    #[arg(long)]
    pub scope: Option<String>,
    /// PVE node within the scope. For an LXC, the orca member of that name runs
    /// the request; omitted, this host does.
    #[arg(long)]
    pub node: Option<String>,
    /// Push the bytes even if they do not parse as the format `path`'s extension
    /// declares. The escape hatch for repairing an already-corrupt file with an
    /// intermediate state; every use is logged at WARN with the parse error.
    #[arg(long)]
    pub allow_unparseable: bool,
}

/// Refuse to plant a config a service cannot read. `/etc/jellyfin/network.xml` on
/// frigg sat unparseable from 2026-03-15 to 2026-09-24 — Jellyfin fell back to
/// defaults and silently discarded six months of real config while looking
/// healthy. Unknown extensions pass through untouched; `allow_unparseable` is the
/// logged opt-out for repairing an already-broken file.
fn check_contents_parse(path: &str, contents: &[u8], allow_unparseable: bool) -> Result<()> {
    // The decision itself is shared (`utils::config_format::guard`) so the
    // local-file write path gets the same guard rather than its own near-copy.
    if let Some(overridden) =
        utils::config_format::guard(Path::new(path), contents, allow_unparseable)?
    {
        tracing::warn!(
            path,
            error = %overridden,
            "guest.write_file forced past config validation"
        );
    }
    Ok(())
}

/// [MUTATES STATE] Write a file into a guest — the confined `lxc-push` seam for an LXC, the
/// guest-agent `file-write` for a VM. Admin-only and side-effecting — mirrors the
/// `orca admin lxc-push` privilege boundary; the payload never rides argv.
#[orca_tool(
    domain = "guest",
    verb = "write_file",
    role = "admin",
    tool_callable = true
)]
async fn guest_write_file(args: GuestWriteFileArgs, ctx: &ToolCtx) -> Result<GuestWriteFileOutput> {
    check_contents_parse(&args.path, args.contents.as_bytes(), args.allow_unparseable)?;
    let provider = provider_for(&args.id).await;
    if let Some(node) = remote_node(
        provider,
        args.node.as_deref(),
        crate::host_identity::hostname(),
    ) {
        let node = node.to_string();
        let local = GuestWriteFileArgs { node: None, ..args };
        return dispatch::cli::exec_remote::<GuestWriteFile>(&node, local, ctx).await;
    }
    // Same addressing rule as `guest.exec`: the id is the address, orca finds
    // the endpoint.
    let scope = resolve_scope(&args.id, args.scope.clone()).await;
    let guest = GuestRef {
        scope,
        node: args.node.clone(),
        id: args.id.clone(),
    };
    let out = GuestWriteFileOutput {
        path: args.path.clone(),
        bytes: args.contents.len() as u64,
    };
    if provider == VM_PROVIDER_NAME {
        let target = GuestAgentKeyTarget(guest);
        tokio::time::timeout(VM_WRITE_DEADLINE, write_vm_file(&target, &args))
            .await
            .unwrap_or_else(|_| {
                bail!(
                    "guest write exceeded its {}s deadline",
                    VM_WRITE_DEADLINE.as_secs()
                )
            })?;
        return Ok(out);
    }
    let req = WriteFileRequest {
        path: args.path,
        contents: args.contents.into_bytes(),
        mode: args.mode,
        owner: args.owner,
        parent_mode: args.parent_mode,
    };
    contract::guest_exec::write_file(provider, guest, req).await?;
    Ok(out)
}

async fn write_vm_file(target: &dyn KeyTarget, args: &GuestWriteFileArgs) -> Result<()> {
    if !args.path.starts_with('/') || args.path.split('/').any(|s| s == "..") {
        bail!("guest path '{}' must be absolute with no '..'", args.path);
    }
    let parent = Path::new(&args.path)
        .parent()
        .and_then(Path::to_str)
        .unwrap_or("/")
        .to_string();
    if authorized_keys::file_type(target, &args.path)
        .await?
        .as_deref()
        == Some("symbolic link")
    {
        bail!(
            "guest path '{}' is a symlink; refusing to follow it",
            args.path
        );
    }
    let creates_parent = args
        .parent_mode
        .as_deref()
        .is_some_and(|m| !m.trim().is_empty());
    authorized_keys::require_root_safe(target, &parent, creates_parent).await?;
    let mut created = Vec::new();
    if let Some(mode) = args.parent_mode.as_deref().filter(|m| !m.trim().is_empty()) {
        crate::lxc_exec::validate_mode(mode).map_err(anyhow::Error::msg)?;
        crate::lxc_exec::validate_push_path(&args.path).map_err(anyhow::Error::msg)?;
        created = authorized_keys::ensure_dir_chain(
            target,
            &parent,
            mode.trim(),
            args.owner.as_deref(),
            &|c| crate::lxc_exec::validate_push_path(c).map_err(anyhow::Error::msg),
        )
        .await?;
    } else if authorized_keys::file_type(target, &parent)
        .await?
        .as_deref()
        != Some("directory")
    {
        bail!("parent directory '{parent}' does not exist in guest; pass parentMode to create it");
    }
    authorized_keys::require_root_safe(target, &parent, false).await?;
    authorized_keys::write_file(
        target,
        args.contents.as_bytes(),
        &args.path,
        args.mode
            .as_deref()
            .map(str::trim)
            .filter(|m| !m.is_empty()),
        args.owner
            .as_deref()
            .map(str::trim)
            .filter(|o| !o.is_empty()),
    )
    .await?;
    authorized_keys::chown_created(
        target,
        &created,
        args.owner
            .as_deref()
            .map(str::trim)
            .filter(|o| !o.is_empty()),
    )
    .await?;
    match authorized_keys::file_type(target, &args.path)
        .await?
        .as_deref()
    {
        Some(t) if t.starts_with("regular") => Ok(()),
        _ => bail!(
            "write reported success but '{}' is not a regular file in the guest",
            args.path
        ),
    }
}

const VM_WRITE_DEADLINE: std::time::Duration = std::time::Duration::from_secs(300);

const VM_AGENT_INPUT_MAX_CHARS: usize = 65536;

const VM_AGENT_INPUT_CHUNK: usize = 60 * 1024;

const _: () = assert!(VM_AGENT_INPUT_CHUNK <= VM_AGENT_INPUT_MAX_CHARS);

#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, Default, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct GuestWriteFileOutput {
    pub path: String,
    pub bytes: u64,
}

const VM_AUTHORIZE_DEADLINE: std::time::Duration = std::time::Duration::from_secs(300);

struct GuestAgentKeyTarget(GuestRef);

impl KeyTarget for GuestAgentKeyTarget {
    fn run(&self, argv: Vec<String>, input: Option<Vec<u8>>) -> BoxFuture<'_, Result<RunOut>> {
        Box::pin(async move {
            let req = ExecRequest {
                command: argv,
                input_data: input,
                ..Default::default()
            };
            let out = contract::guest_exec::exec(VM_PROVIDER_NAME, self.0.clone(), req).await?;
            if out.timed_out {
                bail!("guest {} exec timed out", self.0.id);
            }
            if out.stdout_truncated {
                bail!("guest {} exec output was truncated; refusing", self.0.id);
            }
            Ok(RunOut {
                exit_code: out.exit_code,
                stdout: out.stdout,
                stderr: out.stderr,
            })
        })
    }

    fn max_input(&self) -> Option<usize> {
        Some(VM_AGENT_INPUT_CHUNK)
    }
}

#[derive(clap::Args, Serialize, Deserialize, JsonSchema, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct GuestAuthorizeKeyArgs {
    /// Target guest id (a Proxmox vmid — LXC or VM).
    #[arg(long)]
    pub id: String,
    /// OpenSSH public key line to authorize.
    #[arg(long)]
    pub key: String,
    /// Guest account whose `~/.ssh/authorized_keys` receives the key.
    #[arg(long, default_value = "root")]
    pub user: String,
    /// PVE endpoint the guest lives in. Only the VM/guest-agent backend needs it.
    #[arg(long)]
    pub scope: Option<String>,
    /// PVE node within the scope. For an LXC, the orca member of that name runs
    /// the request; omitted, this host does.
    #[arg(long)]
    pub node: Option<String>,
}

/// [MUTATES STATE] Append an SSH public key to a guest user's `authorized_keys`
/// idempotently, creating `~/.ssh` 0700 and the file 0600 owned by the user.
#[orca_tool(domain = "guest", verb = "authorize_key", role = "admin")]
async fn guest_authorize_key(
    args: GuestAuthorizeKeyArgs,
    ctx: &ToolCtx,
) -> Result<AuthorizeOutcome> {
    let user = if args.user.is_empty() {
        "root".to_string()
    } else {
        args.user.clone()
    };
    authorized_keys::validate_user(&user)?;
    let key = authorized_keys::validate_public_key(&args.key)?;
    let provider = provider_for(&args.id).await;
    if let Some(node) = remote_node(
        provider,
        args.node.as_deref(),
        crate::host_identity::hostname(),
    ) {
        let node = node.to_string();
        let local = GuestAuthorizeKeyArgs { node: None, ..args };
        return dispatch::cli::exec_remote::<GuestAuthorizeKey>(&node, local, ctx).await;
    }
    let scope = resolve_scope(&args.id, args.scope).await;
    let guest = GuestRef {
        scope,
        node: args.node,
        id: args.id,
    };
    if provider == VM_PROVIDER_NAME {
        return tokio::time::timeout(
            VM_AUTHORIZE_DEADLINE,
            authorized_keys::authorize(&GuestAgentKeyTarget(guest), &user, &key),
        )
        .await
        .unwrap_or_else(|_| {
            bail!(
                "authorize exceeded its {}s deadline",
                VM_AUTHORIZE_DEADLINE.as_secs()
            )
        });
    }
    let vmid: u32 = guest
        .id
        .parse()
        .with_context(|| format!("guest id '{}' is not a numeric LXC vmid", guest.id))?;
    let res = run_privileged_lxc_push(&authorize_op(vmid, &user, &key)).await;
    if !res.ok {
        bail!("{}", res.error);
    }
    Ok(AuthorizeOutcome {
        path: res.path,
        user,
        added: !res.unchanged,
    })
}

fn authorize_op(vmid: u32, user: &str, key: &str) -> LxcPushOp {
    LxcPushOp {
        vmid,
        contents: key.as_bytes().to_vec(),
        authorize_key_for: Some(user.to_string()),
        ..Default::default()
    }
}

/// Register the core-owned `proxmox-lxc` guest-exec provider. Called once at
/// daemon startup, *after* the capability probe: a host with no proxmox has no
/// `pct` seam, so advertising the backend there would only produce dead tools.
pub fn register_builtin_providers() {
    if !crate::capability::is_available("proxmox") {
        return;
    }
    register_provider(Arc::new(ProxmoxGuestExec));
}

#[cfg(test)]
#[allow(clippy::disallowed_types)]
mod tests {
    use super::*;
    use serde_json::json;

    fn hermetic_ctx() -> ToolCtx {
        plugin_toolkit::tool_manifest::minimal_ctx()
    }

    fn plugin_parent(role: &str, args: serde_json::Value) -> spec::surfaces::Invocation {
        let mut c = hermetic_ctx();
        c.set_verified_caller(Some(contract::CallerIdentity {
            user_id: format!("u-{role}"),
            username: role.into(),
            role: role.into(),
            can_mutate: false,
        }));
        spec::surfaces::Invocation::from_ctx(&c)
            .unwrap()
            .for_plugin_invoke(true, role, &[], &args)
            .with_tool_calls(&["guest.read_packages".to_string(), "guest.exec".to_string()])
    }

    fn call(tool: &str, inv: &spec::surfaces::Invocation) -> Result<serde_json::Value> {
        dispatch::init().expect("core-verb key claimable in this test process");
        plugin_loader::tool_call::handle_with(
            json!({ "tool": tool, "args": { "id": "100" } }),
            "security",
            Some(inv),
            hermetic_ctx(),
        )
    }

    #[derive(Clone, Copy)]
    enum Fault {
        None,
        Truncated,
        TimedOut,
        Signalled,
    }

    struct FakeGuest(Fault);

    struct RegistryGuard(Option<Arc<dyn GuestExec>>);

    impl RegistryGuard {
        fn install(fault: Fault) -> Self {
            let prior = contract::guest_exec::provider(PROVIDER_NAME);
            register_provider(Arc::new(FakeGuest(fault)));
            Self(prior)
        }
    }

    impl Drop for RegistryGuard {
        fn drop(&mut self) {
            match self.0.take() {
                Some(prior) => register_provider(prior),
                None => _ = contract::guest_exec::deregister_provider(PROVIDER_NAME),
            }
        }
    }

    impl GuestExec for FakeGuest {
        fn name(&self) -> &str {
            PROVIDER_NAME
        }

        fn exec(&self, _guest: GuestRef, req: ExecRequest) -> BoxFuture<'_, Result<ExecOutput>> {
            let fault = self.0;
            let (code, stdout) = match req.command.join(" ").as_str() {
                "cat /etc/os-release" => (0, "ID=debian\n"),
                "cat /var/lib/dpkg/status" => (0, "Package: openssl\nVersion: 3.0.15\n"),
                cmd if cmd.starts_with("rpm -qa") => (0, "https://u:hunter2@example"),
                _ => (1, ""),
            };
            let is_dpkg = req.command.join(" ") == "cat /var/lib/dpkg/status";
            Box::pin(async move {
                let mut out = ExecOutput {
                    exit_code: Some(code),
                    stdout: stdout.to_string(),
                    ..Default::default()
                };
                match fault {
                    Fault::Truncated if is_dpkg => out.stdout_truncated = true,
                    Fault::TimedOut if is_dpkg => {
                        out.exit_code = None;
                        out.timed_out = true;
                    }
                    Fault::Signalled if is_dpkg => {
                        out.exit_code = None;
                        out.signal = Some(9);
                    }
                    _ => {}
                }
                Ok(out)
            })
        }

        fn write_file(
            &self,
            _guest: GuestRef,
            _req: WriteFileRequest,
        ) -> BoxFuture<'_, Result<()>> {
            Box::pin(async { bail!("read-only fake") })
        }
    }

    #[test]
    fn guest_exec_is_not_reachable_through_a_plugin() {
        assert!(!dispatch::tool_roles::is_tool_callable("guest.exec"));
        let err = call(
            "guest.exec",
            &plugin_parent("admin", json!({ "execute": true })),
        )
        .unwrap_err()
        .to_string();
        assert!(err.contains("not marked tool_callable"), "{err}");
    }

    #[test]
    fn read_packages_is_tool_callable_at_admin_role() {
        assert!(dispatch::tool_roles::is_tool_callable(
            "guest.read_packages"
        ));
        assert_eq!(
            dispatch::tool_roles::known_role("guest.read_packages"),
            Some("admin")
        );
    }

    #[test]
    fn a_system_invocation_cannot_read_packages_through_a_plugin() {
        let err = plugin_loader::tool_call::handle_with(
            json!({ "tool": "guest.read_packages", "args": { "id": "100" } }),
            "security",
            Some(&spec::surfaces::Invocation::system()),
            hermetic_ctx(),
        )
        .unwrap_err()
        .to_string();
        assert!(err.contains("no authenticated caller"), "{err}");
    }

    #[test]
    fn an_unconfirmed_admin_parent_is_refused_because_read_packages_has_no_dry_run() {
        let err = call("guest.read_packages", &plugin_parent("admin", json!({})))
            .unwrap_err()
            .to_string();
        assert!(err.contains("does not support dryRun"), "{err}");
    }

    #[test]
    #[serial_test::serial(guest_exec_registry)]
    fn a_confirmed_admin_parent_reads_packages_with_secrets_scrubbed() {
        let _registry = RegistryGuard::install(Fault::None);
        let out = call(
            "guest.read_packages",
            &plugin_parent("admin", json!({ "execute": true })),
        )
        .unwrap();
        assert_eq!(out["dpkgStatus"], "Package: openssl\nVersion: 3.0.15\n");
        assert!(out["apkInstalled"].is_null(), "{out}");
        assert_eq!(out["rpmPackages"], utils::scrub::REDACTED);
        assert_eq!(out["osRelease"], "ID=debian\n");
        assert_eq!(out["truncated"], false);
    }

    fn read_packages_with(fault: Fault) -> Result<serde_json::Value> {
        let _registry = RegistryGuard::install(fault);
        call(
            "guest.read_packages",
            &plugin_parent("admin", json!({ "execute": true })),
        )
    }

    #[test]
    #[serial_test::serial(guest_exec_registry)]
    fn a_truncated_source_is_flagged() {
        let out = read_packages_with(Fault::Truncated).unwrap();
        assert_eq!(out["truncated"], true, "{out}");
    }

    #[test]
    #[serial_test::serial(guest_exec_registry)]
    fn a_timed_out_source_is_an_error_not_an_absent_package_db() {
        let err = read_packages_with(Fault::TimedOut).unwrap_err().to_string();
        assert!(err.contains("timed out"), "{err}");
    }

    #[test]
    #[serial_test::serial(guest_exec_registry)]
    fn a_signal_killed_source_is_an_error_not_an_absent_package_db() {
        let err = read_packages_with(Fault::Signalled)
            .unwrap_err()
            .to_string();
        assert!(err.contains("killed"), "{err}");
    }

    #[test]
    fn the_seam_result_carries_its_truncation_flags() {
        let out = output_from(LxcExecResult {
            stdout_truncated: true,
            stderr_truncated: true,
            ..Default::default()
        });
        assert!(out.stdout_truncated && out.stderr_truncated);
    }

    // A duplicate registry name does not error — `register_provider` REPLACES by
    // name, so colliding with the plugin's `"proxmox"` VM backend silently swaps
    // this LXC transport out and `guest.exec` starts demanding `scope`/`node`.
    #[test]
    fn core_provider_name_does_not_collide_with_plugin() {
        assert_ne!(PROVIDER_NAME, "proxmox");
        assert_eq!(PROVIDER_NAME, "proxmox-lxc");
    }

    #[test]
    fn kind_routes_to_the_transport_that_can_reach_it() {
        assert_eq!(provider_for_kind(Some("lxc")), "proxmox-lxc");
        assert_eq!(provider_for_kind(Some("container")), "proxmox-lxc");
        assert_eq!(provider_for_kind(Some("vm")), "proxmox");
        assert_eq!(provider_for_kind(Some("qemu")), "proxmox");
        // Unknown/absent kind falls back to the always-present in-tree backend.
        assert_eq!(provider_for_kind(Some("tv_show")), "proxmox-lxc");
        assert_eq!(provider_for_kind(None), "proxmox-lxc");
    }

    #[test]
    fn op_maps_guest_id_and_argv() {
        let op = op_from(
            &GuestRef {
                id: "100".into(),
                ..Default::default()
            },
            &ExecRequest {
                command: vec!["df".into(), "-h".into()],
                ..Default::default()
            },
        )
        .expect("numeric vmid maps");
        assert_eq!(op.vmid, 100);
        assert_eq!(op.argv, vec!["df".to_string(), "-h".to_string()]);
    }

    #[test]
    fn op_rejects_non_numeric_guest_id() {
        assert!(
            op_from(
                &GuestRef {
                    id: "example".into(),
                    ..Default::default()
                },
                &ExecRequest::default(),
            )
            .is_err()
        );
    }

    // The exact frigg corruption: every attribute quote stripped by an
    // over-eager sed. IPs are 10.0.0.x — never real fleet addresses.
    const BROKEN_NETWORK_XML: &str = r#"<?xml version=1.0 encoding=utf-8?>
<NetworkConfiguration>
  <KnownProxies>
    <string>10.0.0.5</string>
  </KnownProxies>
</NetworkConfiguration>
"#;

    #[test]
    fn write_file_refuses_an_unparseable_config() {
        let err = check_contents_parse(
            "/etc/jellyfin/network.xml",
            BROKEN_NETWORK_XML.as_bytes(),
            false,
        )
        .expect_err("a config that does not parse must not reach the guest");
        let msg = format!("{err:#}");
        assert!(msg.contains("network.xml"), "names the file: {msg}");
        assert!(
            msg.contains("--allow-unparseable"),
            "points at the opt-out: {msg}"
        );
    }

    #[test]
    fn write_file_allows_a_valid_config_and_unknown_formats() {
        check_contents_parse(
            "/etc/jellyfin/network.xml",
            br#"<?xml version="1.0" encoding="utf-8"?><NetworkConfiguration/>"#,
            false,
        )
        .unwrap();
        // Opaque bytes must never be blocked just because we cannot name them.
        check_contents_parse("/etc/ssl/mesh.pem", b"-----BEGIN CERTIFICATE-----\n", false).unwrap();
    }

    #[test]
    fn the_escape_hatch_permits_a_forced_repair_write() {
        check_contents_parse(
            "/etc/jellyfin/network.xml",
            BROKEN_NETWORK_XML.as_bytes(),
            true,
        )
        .expect("--allow-unparseable forces the write");
    }

    #[test]
    fn push_op_maps_guest_id_and_fields() {
        let op = push_op_from(
            &GuestRef {
                id: "100".into(),
                ..Default::default()
            },
            WriteFileRequest {
                path: "/etc/example.conf".into(),
                contents: b"hi".to_vec(),
                mode: Some("0640".into()),
                owner: Some("root:root".into()),
                parent_mode: Some("0750".into()),
            },
        )
        .expect("numeric vmid maps");
        assert_eq!(op.vmid, 100);
        assert_eq!(op.path, "/etc/example.conf");
        assert_eq!(op.contents, b"hi".to_vec());
        assert_eq!(op.mode.as_deref(), Some("0640"));
        assert_eq!(op.owner.as_deref(), Some("root:root"));
        assert_eq!(op.parent_mode.as_deref(), Some("0750"));
        assert_eq!(op.authorize_key_for, None);
    }

    #[test]
    fn authorize_op_rides_the_push_seam_with_an_empty_path() {
        let op = authorize_op(112, "root", "ssh-ed25519 AAAA");
        assert_eq!(op.vmid, 112);
        assert_eq!(op.authorize_key_for.as_deref(), Some("root"));
        assert!(op.path.is_empty());
        assert_eq!(op.contents, b"ssh-ed25519 AAAA".to_vec());
    }

    #[test]
    fn write_file_output_is_never_null() {
        let v = serde_json::to_value(GuestWriteFileOutput {
            path: "/etc/x".into(),
            bytes: 3,
        })
        .unwrap();
        assert_eq!(v, json!({ "path": "/etc/x", "bytes": 3 }));
    }

    #[test]
    fn push_op_rejects_non_numeric_guest_id() {
        assert!(
            push_op_from(
                &GuestRef {
                    id: "example".into(),
                    ..Default::default()
                },
                WriteFileRequest {
                    path: "/etc/example.conf".into(),
                    contents: b"x".to_vec(),
                    ..Default::default()
                },
            )
            .is_err()
        );
    }

    #[test]
    fn an_lxc_on_another_node_is_forwarded_to_that_member() {
        assert_eq!(
            remote_node(PROVIDER_NAME, Some("thor"), "loki"),
            Some("thor")
        );
        assert_eq!(
            remote_node(PROVIDER_NAME, Some("thor"), "loki.example.lan"),
            Some("thor")
        );
    }

    #[test]
    fn an_lxc_on_this_node_runs_locally() {
        assert_eq!(remote_node(PROVIDER_NAME, Some("thor"), "thor"), None);
        assert_eq!(
            remote_node(PROVIDER_NAME, Some("Thor"), "thor.example.lan"),
            None
        );
        assert_eq!(remote_node(PROVIDER_NAME, None, "thor"), None);
        assert_eq!(remote_node(PROVIDER_NAME, Some(""), "thor"), None);
    }

    struct VmFake {
        parent_mode: &'static str,
        ran: std::sync::Mutex<Vec<(String, Option<usize>)>>,
        moved: std::sync::atomic::AtomicBool,
    }

    impl VmFake {
        fn new(parent_mode: &'static str) -> Self {
            Self {
                parent_mode,
                ran: Default::default(),
                moved: Default::default(),
            }
        }
        fn ran(&self) -> Vec<String> {
            self.ran
                .lock()
                .unwrap()
                .iter()
                .map(|r| r.0.clone())
                .collect()
        }
    }

    impl KeyTarget for VmFake {
        fn run(&self, argv: Vec<String>, input: Option<Vec<u8>>) -> BoxFuture<'_, Result<RunOut>> {
            self.ran
                .lock()
                .unwrap()
                .push((argv.join(" "), input.as_ref().map(Vec::len)));
            let a: Vec<&str> = argv.iter().map(String::as_str).collect();
            let (code, stdout) = match a.as_slice() {
                ["stat", "-c", "%F", "--", "/srv/app"] => (0, "directory".to_string()),
                ["stat", "-c", "%F", "--", "/srv/app/x.conf"] => {
                    if self.moved.load(std::sync::atomic::Ordering::SeqCst) {
                        (0, "regular file".to_string())
                    } else {
                        (1, String::new())
                    }
                }
                ["stat", "-c", "%u %a", "--", "/srv"] => (0, format!("0 {}", self.parent_mode)),
                ["stat", "-c", "%u %a", "--", _] => (0, "0 755".to_string()),
                ["getfacl", "-c", "--", _] => (0, "user::rwx\n".to_string()),
                ["mktemp", "--", t] => (0, t.replace("XXXXXX", "q1w2e3")),
                ["mv", "-f", "--", _, _] => {
                    self.moved.store(true, std::sync::atomic::Ordering::SeqCst);
                    (0, String::new())
                }
                _ => (0, String::new()),
            };
            Box::pin(async move {
                Ok(RunOut {
                    exit_code: Some(code),
                    stdout,
                    ..Default::default()
                })
            })
        }

        fn max_input(&self) -> Option<usize> {
            Some(VM_AGENT_INPUT_CHUNK)
        }
    }

    fn vm_args(contents: String) -> GuestWriteFileArgs {
        GuestWriteFileArgs {
            id: "200".into(),
            path: "/srv/app/x.conf".into(),
            contents,
            mode: Some("0640".into()),
            ..Default::default()
        }
    }

    #[tokio::test]
    async fn a_vm_write_goes_through_mktemp_stdin_and_mv_never_the_root_agent_file_write() {
        let t = VmFake::new("755");
        let body = "x".repeat(VM_AGENT_INPUT_CHUNK * 2 + 10);
        write_vm_file(&t, &vm_args(body.clone())).await.unwrap();
        let ran = t.ran.lock().unwrap().clone();
        let writes: Vec<_> = ran.iter().filter_map(|r| r.1).collect();
        assert_eq!(writes, vec![VM_AGENT_INPUT_CHUNK, VM_AGENT_INPUT_CHUNK, 10]);
        let cmds = t.ran();
        assert!(cmds.iter().any(|c| c.starts_with("getfacl -c -- /srv")));
        let mv = cmds
            .iter()
            .position(|c| c.starts_with("mv -f -- /srv/app/.orca-push.q1w2e3 /srv/app/x.conf"))
            .unwrap();
        let chain = cmds
            .iter()
            .position(|c| c == "stat -c %u %a -- /srv")
            .unwrap();
        let mktemp = cmds.iter().position(|c| c.starts_with("mktemp")).unwrap();
        assert!(chain < mktemp && mktemp < mv);
    }

    #[test]
    fn the_vm_chunk_fits_the_raw_input_data_cap_pve_enforces_before_base64() {
        assert_eq!(VM_AGENT_INPUT_MAX_CHARS, 65536);
        let payload = "é😀a".repeat(VM_AGENT_INPUT_CHUNK);
        for chunk in authorized_keys::chunks(payload.as_bytes(), Some(VM_AGENT_INPUT_CHUNK)) {
            let chunk = std::str::from_utf8(chunk).unwrap();
            assert!(chunk.chars().count() <= VM_AGENT_INPUT_MAX_CHARS);
        }
    }

    #[tokio::test]
    async fn a_vm_write_through_a_world_writable_dir_is_refused_before_mktemp() {
        let t = VmFake::new("1777");
        let err = write_vm_file(&t, &vm_args("x".into())).await.unwrap_err();
        assert!(err.to_string().contains("refusing a root write"), "{err}");
        assert!(t.ran().iter().all(|c| !c.starts_with("mktemp")));
    }

    #[test]
    fn the_vm_backend_keeps_node_as_a_pve_locator() {
        assert_eq!(remote_node("proxmox", Some("thor"), "loki"), None);
    }

    fn unit(manager: &str) -> contract::unit::UnitId {
        contract::unit::UnitId {
            manager: manager.to_string(),
            kind: "vm".into(),
            id: "113".into(),
            name: "jellyfin".into(),
        }
    }

    #[test]
    fn the_pve_scope_comes_off_the_unit_so_a_caller_need_not_know_it() {
        // The bug: `guest.exec` refused with "scope (PVE endpoint) is required"
        // and the caller had no way to know the endpoint, so diagnosing a guest
        // meant ssh + pct exec by hand (#563).
        assert_eq!(
            scope_from_unit(Some(&unit("proxmox@cluster-a")), None),
            Some("cluster-a".to_string())
        );
    }

    #[test]
    fn an_explicit_scope_still_wins_over_the_registry() {
        // A stale registry must not be unoverridable.
        assert_eq!(
            scope_from_unit(Some(&unit("proxmox@cluster-a")), Some("cluster-b")),
            Some("cluster-b".to_string())
        );
    }

    #[test]
    fn an_unscoped_manager_yields_nothing_rather_than_a_guess() {
        // A bare `proxmox` manager carries no endpoint; inventing one would send
        // the call somewhere the operator never named.
        assert_eq!(scope_from_unit(Some(&unit("proxmox")), None), None);
        assert_eq!(scope_from_unit(None, None), None);
    }
}
