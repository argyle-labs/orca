//! Core-owned `guest_exec` provider backed by orca's privileged LXC seam.
//!
//! This is the in-tree counterpart to the plugin-loaded [`contract::guest_exec`]
//! providers: rather than a subprocess plugin, core registers a `"proxmox-lxc"`
//! provider at daemon startup that routes an [`ExecRequest`] straight to the
//! existing `orca admin lxc-exec` seam (via [`crate::lxc_exec::run_privileged_lxc`]).
//! The exec surface stays allowlisted by that seam — a request whose `argv[0]`
//! is not on [`crate::lxc_exec::ALLOWED_COMMANDS`] is refused root-side.
//!
//! `write_file` routes through a dedicated `pct push` seam (`orca admin
//! lxc-push`) — deliberately NOT the exec allowlist, so file bytes never force
//! allowlisting a shell/`tee`/`dd`.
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
use derive_tool::orca_tool;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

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
        Some("vm" | "qemu") => VM_PROVIDER_NAME,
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
/// the root `pct push` executor. Pure so the mapping is unit-testable.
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
        truncated: contract::guest_exec::OutputTruncation {
            stdout: res.truncation.stdout_truncated,
            stderr: res.truncation.stderr_truncated,
        },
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

#[derive::orca_struct(args)]
#[serde(rename_all = "camelCase", default)]
#[derive(Debug)]
pub struct GuestExecArgs {
    #[arg(long)]
    #[orca(
        description = "Target guest id (a Proxmox vmid — LXC or VM; the backend is chosen from the unit registry's kind for this id)."
    )]
    pub id: String,
    #[arg(long = "arg", value_name = "ARG")]
    #[orca(
        description = "Command + args to run inside the guest. `argv[0]` must be on the lxc-exec allowlist or the seam refuses it."
    )]
    pub argv: Vec<String>,
    #[arg(long)]
    #[orca(description = "Overall deadline in milliseconds. Omit for the provider default.")]
    pub timeout_ms: Option<u64>,
    #[arg(long)]
    #[orca(
        description = "PVE endpoint the guest lives in. Only the VM/guest-agent backend needs it."
    )]
    pub scope: Option<String>,
    #[arg(long)]
    #[orca(
        description = "PVE node within the scope. For an LXC, the orca member of that name runs the request; omitted, this host does."
    )]
    pub node: Option<String>,
}

#[orca_tool(
    id = "ec2a58fc-7278-7eaa-a73d-eff6bfea6001",
    domain = "guest",
    verb = "exec",
    role = "admin",
    description = "[MUTATES STATE] Run an allowlisted command inside a guest, returning its captured stdout/stderr/exit code. Routes to the LXC seam or the VM guest-agent backend by the guest's kind. Admin-only and side-effecting — mirrors the `orca admin lxc-exec` privilege boundary."
)]
async fn guest_exec_run(args: GuestExecArgs, ctx: &ToolCtx) -> Result<ExecOutput> {
    let provider = provider_for(&args.id).await;
    if let Some(node) = remote_node(
        provider,
        args.node.as_deref(),
        system::host_identity::hostname(),
    ) {
        let node = node.to_owned();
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

#[derive::orca_struct(args)]
#[serde(rename_all = "camelCase", default)]
#[derive(Debug)]
pub struct GuestReadPackagesArgs {
    #[arg(long)]
    #[orca(description = "Target guest id (a Proxmox vmid — LXC or VM).")]
    pub id: String,
    #[arg(long)]
    #[orca(
        description = "PVE endpoint the guest lives in. Only the VM/guest-agent backend needs it."
    )]
    pub scope: Option<String>,
    #[arg(long)]
    #[orca(description = "PVE node within the scope. Only the VM/guest-agent backend needs it.")]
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

#[orca_tool(
    id = "5ed8a9ca-0eb7-71e5-a04c-b49b0a7e321c",
    domain = "guest",
    verb = "read_packages",
    role = "admin",
    execute_gated = false,
    tool_callable = true,
    description = "Read a guest's OS release and installed-package databases through a fixed command set."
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
            command: argv.iter().map(ToString::to_string).collect(),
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
        truncated |= out.exit_code == Some(0) && out.truncated.stdout;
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

#[derive::orca_struct(args)]
#[serde(rename_all = "camelCase", default)]
pub struct GuestWriteFileArgs {
    #[arg(long)]
    #[orca(
        description = "Target guest id (a Proxmox vmid — LXC or VM; the backend is chosen from the unit registry's kind for this id)."
    )]
    pub id: String,
    #[arg(long)]
    #[orca(description = "Absolute destination path inside the guest.")]
    pub path: String,
    #[arg(long)]
    #[orca(
        description = "File contents. Slice-2 CLI surface takes UTF-8 text mapped to bytes; a future slice can add a base64/`@file` form for binary/secret payloads."
    )]
    pub contents: String,
    #[arg(long)]
    #[orca(
        description = "POSIX mode as an octal string (e.g. `0640`). Omit for the guest default."
    )]
    pub mode: Option<String>,
    #[arg(long)]
    #[orca(description = "Owner as `user` or `user:group`. Omit for the guest default.")]
    pub owner: Option<String>,
    #[arg(long)]
    #[orca(
        description = "PVE endpoint the guest lives in. Only the VM/guest-agent backend needs it."
    )]
    pub scope: Option<String>,
    #[arg(long)]
    #[orca(
        description = "PVE node within the scope. For an LXC, the orca member of that name runs the request; omitted, this host does."
    )]
    pub node: Option<String>,
    #[arg(long)]
    #[orca(
        description = "Push the bytes even if they do not parse as the format `path`'s extension declares. The escape hatch for repairing an already-corrupt file with an intermediate state; every use is logged at WARN with the parse error."
    )]
    pub allow_unparseable: bool,
}

impl std::fmt::Debug for GuestWriteFileArgs {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GuestWriteFileArgs")
            .field("id", &self.id)
            .field("path", &self.path)
            .field("contents", &format!("<{} bytes>", self.contents.len()))
            .field("mode", &self.mode)
            .field("owner", &self.owner)
            .field("scope", &self.scope)
            .field("node", &self.node)
            .field("allow_unparseable", &self.allow_unparseable)
            .finish()
    }
}

/// Refuse to plant a config a service cannot read. `/etc/jellyfin/network.xml` on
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

#[orca_tool(
    id = "777df7a5-1d80-7141-85fd-416559aa9d9e",
    domain = "guest",
    verb = "write_file",
    role = "admin",
    tool_callable = true,
    description = "[MUTATES STATE] Write a file into a guest — the confined `pct push` seam for an LXC, the guest-agent `file-write` for a VM. Admin-only and side-effecting — mirrors the `orca admin lxc-push` privilege boundary; the payload never rides argv."
)]
async fn guest_write_file(args: GuestWriteFileArgs, ctx: &ToolCtx) -> Result<()> {
    check_contents_parse(&args.path, args.contents.as_bytes(), args.allow_unparseable)?;
    let provider = provider_for(&args.id).await;
    if let Some(node) = remote_node(
        provider,
        args.node.as_deref(),
        system::host_identity::hostname(),
    ) {
        let node = node.to_owned();
        let local = GuestWriteFileArgs { node: None, ..args };
        return dispatch::cli::exec_remote::<GuestWriteFile>(&node, local, ctx).await;
    }
    // Same addressing rule as `guest.exec`: the id is the address, orca finds
    // the endpoint.
    let scope = resolve_scope(&args.id, args.scope).await;
    let guest = GuestRef {
        scope,
        node: args.node,
        id: args.id,
    };
    let req = WriteFileRequest {
        path: args.path,
        contents: args.contents.into_bytes(),
        mode: args.mode,
        owner: args.owner,
    };
    contract::guest_exec::write_file(provider, guest, req).await
}

pub fn register_builtin_providers() {
    if !system::capability::is_available("proxmox") {
        return;
    }
    register_provider(Arc::new(ProxmoxGuestExec));
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn hermetic_ctx() -> ToolCtx {
        plugin_toolkit::tool_manifest::minimal_ctx(contract::config::OrcaEnv::default())
    }

    fn plugin_parent(role: &str, execute: bool) -> spec::surfaces::Invocation {
        let args = if execute {
            json!({ "execute": true })
        } else {
            json!({})
        };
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
            .with_tool_calls(&["guest.read_packages".to_owned(), "guest.exec".to_owned()])
    }

    fn call(tool: &str, inv: &spec::surfaces::Invocation) -> Result<GuestPackagesOutput> {
        dispatch::init().expect("core-verb key claimable in this test process");
        let out = plugin_loader::tool_call::handle_with(
            json!({ "tool": tool, "args": { "id": "100" } }),
            "security",
            Some(inv),
            hermetic_ctx(),
        )?;
        Ok(serde_json::from_value(out)?)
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
                    stdout: stdout.to_owned(),
                    ..Default::default()
                };
                match fault {
                    Fault::Truncated if is_dpkg => out.truncated.stdout = true,
                    Fault::TimedOut if is_dpkg => {
                        out.exit_code = None;
                        out.timed_out = true;
                    }
                    Fault::Signalled if is_dpkg => {
                        out.exit_code = None;
                        out.signal = Some(9);
                    }
                    Fault::None | Fault::Truncated | Fault::TimedOut | Fault::Signalled => {}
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
        let err = call("guest.exec", &plugin_parent("admin", true))
            .unwrap_err()
            .to_string();
        assert!(err.contains("permission denied (ref "), "{err}");
        assert!(!err.contains("tool_callable"), "{err}");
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
        let err = call("guest.read_packages", &plugin_parent("admin", false))
            .unwrap_err()
            .to_string();
        assert!(err.contains("does not support dryRun"), "{err}");
    }

    #[test]
    #[serial_test::serial(guest_exec_registry)]
    fn a_confirmed_admin_parent_reads_packages_with_secrets_scrubbed() {
        let _registry = RegistryGuard::install(Fault::None);
        let out = call("guest.read_packages", &plugin_parent("admin", true)).unwrap();
        assert_eq!(
            out.dpkg_status.as_deref(),
            Some("Package: openssl\nVersion: 3.0.15\n")
        );
        assert!(out.apk_installed.is_none(), "{out:?}");
        assert_eq!(out.rpm_packages.as_deref(), Some(utils::scrub::REDACTED));
        assert_eq!(out.os_release.as_deref(), Some("ID=debian\n"));
        assert!(!out.truncated);
    }

    fn read_packages_with(fault: Fault) -> Result<GuestPackagesOutput> {
        let _registry = RegistryGuard::install(fault);
        call("guest.read_packages", &plugin_parent("admin", true))
    }

    #[test]
    #[serial_test::serial(guest_exec_registry)]
    fn a_truncated_source_is_flagged() {
        let out = read_packages_with(Fault::Truncated).unwrap();
        assert!(out.truncated, "{out:?}");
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
            truncation: crate::lxc_exec::Truncation {
                stdout_truncated: true,
                stderr_truncated: true,
            },
            ..Default::default()
        });
        assert!(out.truncated.stdout && out.truncated.stderr);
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
        assert_eq!(op.argv, vec!["df".to_owned(), "-h".to_owned()]);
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

    // over-eager sed. IPs are 10.0.0.x — never real fleet addresses.
    const BROKEN_NETWORK_XML: &str = r"<?xml version=1.0 encoding=utf-8?>
<NetworkConfiguration>
  <KnownProxies>
    <string>10.0.0.5</string>
  </KnownProxies>
</NetworkConfiguration>
";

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
            },
        )
        .expect("numeric vmid maps");
        assert_eq!(op.vmid, 100);
        assert_eq!(op.path, "/etc/example.conf");
        assert_eq!(op.contents, b"hi".to_vec());
        assert_eq!(op.mode.as_deref(), Some("0640"));
        assert_eq!(op.owner.as_deref(), Some("root:root"));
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
            remote_node(PROVIDER_NAME, Some("node-14"), "node-16"),
            Some("node-14")
        );
        assert_eq!(
            remote_node(PROVIDER_NAME, Some("node-14"), "node-16.example.lan"),
            Some("node-14")
        );
    }

    #[test]
    fn an_lxc_on_this_node_runs_locally() {
        assert_eq!(remote_node(PROVIDER_NAME, Some("node-14"), "node-14"), None);
        assert_eq!(
            remote_node(PROVIDER_NAME, Some("node-14"), "node-14.example.lan"),
            None
        );
        assert_eq!(remote_node(PROVIDER_NAME, None, "node-14"), None);
        assert_eq!(remote_node(PROVIDER_NAME, Some(""), "node-14"), None);
    }

    #[test]
    fn the_vm_backend_keeps_node_as_a_pve_locator() {
        assert_eq!(remote_node("proxmox", Some("node-14"), "node-16"), None);
    }

    fn unit(manager: &str) -> contract::unit::UnitId {
        contract::unit::UnitId {
            manager: manager.to_owned(),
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
            Some("cluster-a".to_owned())
        );
    }

    #[test]
    fn an_explicit_scope_still_wins_over_the_registry() {
        // A stale registry must not be unoverridable.
        assert_eq!(
            scope_from_unit(Some(&unit("proxmox@cluster-a")), Some("cluster-b")),
            Some("cluster-b".to_owned())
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
