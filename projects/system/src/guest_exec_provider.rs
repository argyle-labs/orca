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
use derive::orca_tool;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::lxc_exec::{
    LxcExecMode, LxcExecOp, LxcExecResult, LxcPushOp, LxcUpdater, run_privileged_lxc,
    run_privileged_lxc_push,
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

const FORWARD_GRACE: std::time::Duration = std::time::Duration::from_secs(30);

const PUSH_FORWARD_DEADLINE: std::time::Duration = std::time::Duration::from_secs(150);

fn host_key(name: &str) -> String {
    let name = name.trim().trim_end_matches('.');
    name.split('.').next().unwrap_or(name).to_ascii_lowercase()
}

const OWNER_TTL: std::time::Duration = std::time::Duration::from_secs(60);

type OwnerCache = std::collections::HashMap<(u32, Option<String>), (std::time::Instant, String)>;

static OWNERS: std::sync::LazyLock<std::sync::Mutex<OwnerCache>> =
    std::sync::LazyLock::new(Default::default);

fn owner_from_claims(
    claims: &[contract::topology::TopologyClaim],
    vmid: u32,
    scope: Option<&str>,
) -> Result<String> {
    let id = vmid.to_string();
    let mut nodes: Vec<String> = claims
        .iter()
        .filter(|c| c.kind == "lxc" && c.id == id)
        .filter(|c| scope.is_none_or(|s| c.provider_instance == s))
        .filter_map(|c| c.runs_on.as_deref().map(host_key))
        .collect();
    nodes.sort();
    nodes.dedup();
    match nodes.as_slice() {
        [one] => Ok(one.clone()),
        [] => bail!("no Proxmox node in the topology runs LXC {vmid}"),
        many => bail!(
            "LXC {vmid} is claimed on more than one node ({}); name the PVE endpoint as scope",
            many.join(", ")
        ),
    }
}

async fn lxc_owner(vmid: u32, scope: Option<&str>) -> Result<String> {
    let key = (vmid, scope.map(str::to_string));
    let fresh = |at: &std::time::Instant| at.elapsed() < OWNER_TTL;
    if let Some((at, node)) = OWNERS.lock().unwrap_or_else(|e| e.into_inner()).get(&key)
        && fresh(at)
    {
        return Ok(node.clone());
    }
    let node = owner_from_claims(&crate::topology::collect_claims().await, vmid, scope)?;
    OWNERS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(key, (std::time::Instant::now(), node.clone()));
    Ok(node)
}

async fn remote_owner(vmid: u32, scope: Option<&str>, ctx: &ToolCtx) -> Result<Option<String>> {
    if ctx.service::<crate::mesh::RelayingPeer>().is_ok() {
        return Ok(None);
    }
    let node = lxc_owner(vmid, scope).await?;
    Ok((node != host_key(crate::host_identity::hostname())).then_some(node))
}

fn vmid_of(id: &str) -> Result<u32> {
    id.parse()
        .with_context(|| format!("guest id '{id}' is not a numeric LXC vmid"))
}

fn member_named<'a>(peers: &'a [contract::PeerRef], node: &str) -> Result<&'a contract::PeerRef> {
    let want = host_key(node);
    let mut found = peers
        .iter()
        .filter(|p| !p.is_local && host_key(&p.name) == want);
    match (found.next(), found.next()) {
        (Some(p), None) => Ok(p),
        (None, _) => bail!("no orca member is named '{node}' (the CT's Proxmox node)"),
        (Some(_), Some(_)) => bail!("more than one orca member is named '{node}'; refusing"),
    }
}

#[allow(clippy::disallowed_types)]
async fn forward<T: Serialize>(
    tool: &str,
    node: &str,
    args: &T,
    deadline: std::time::Duration,
    ctx: &ToolCtx,
) -> Result<serde_json::Value> {
    let peers = ctx
        .service::<Arc<dyn contract::RemoteExec>>()?
        .peers()
        .await?;
    let peer = member_named(&peers, node)?;
    let hop = crate::mesh::ExecHop {
        timeout: deadline + FORWARD_GRACE,
        call_chain: ctx.call_chain().to_vec(),
        call_budget_used: ctx
            .call_budget()
            .map(|b| b.load(std::sync::atomic::Ordering::SeqCst)),
    };
    let out = crate::mesh::exec::exec_hop(
        &peer.id,
        tool,
        serde_json::to_value(args)?,
        ctx.caller(),
        ctx.correlation_id().map(str::to_string),
        hop,
    )
    .await?;
    Ok(out.result)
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
        mode: LxcExecMode::Run,
        updater: None,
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
        timed_out: res.timed_out,
        stdout_truncated: res.stdout_truncated,
        stderr_truncated: res.stderr_truncated,
    }
}

const OUTER_GRACE: std::time::Duration = std::time::Duration::from_secs(10);

async fn run_lxc(op: &LxcExecOp, requested_ms: Option<u64>) -> Result<ExecOutput> {
    let floor = crate::lxc_exec::helper_deadline(op) + OUTER_GRACE;
    let timeout = requested_ms
        .map(std::time::Duration::from_millis)
        .map_or(floor, |t| t.max(floor));
    match tokio::time::timeout(timeout, run_privileged_lxc(op)).await {
        Ok(res) if res.timed_out => Ok(output_from(res)),
        Ok(res) if !res.error.is_empty() && res.exit_code.is_none() => bail!("{}", res.error),
        Ok(res) => Ok(output_from(res)),
        Err(_) => Ok(ExecOutput {
            timed_out: true,
            ..Default::default()
        }),
    }
}

impl GuestExec for ProxmoxGuestExec {
    fn name(&self) -> &str {
        PROVIDER_NAME
    }

    fn exec(&self, guest: GuestRef, req: ExecRequest) -> BoxFuture<'_, Result<ExecOutput>> {
        Box::pin(async move { run_lxc(&op_from(&guest, &req)?, Some(req.timeout_ms())).await })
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
    /// Overall deadline in milliseconds. Omit for the provider default; an
    /// LXC exec never waits less than its command's own limit.
    #[arg(long)]
    pub timeout_ms: Option<u64>,
    /// PVE endpoint the guest lives in. Only the VM/guest-agent backend needs it.
    #[arg(long)]
    pub scope: Option<String>,
    /// PVE node within the scope. Only the VM/guest-agent backend needs it; an
    /// LXC runs on the member the topology places it on.
    #[arg(long)]
    pub node: Option<String>,
    /// LXC only: `run` waits for `argv`; `update` starts orca's own recipe for
    /// `updater` detached in a host unit (one per CT); `status` / `log` read
    /// that unit's state / journal.
    #[arg(long, value_enum, default_value_t)]
    pub mode: LxcExecMode,
    /// LXC only, with `mode = update`.
    #[arg(long, value_enum)]
    pub updater: Option<LxcUpdater>,
}

/// [MUTATES STATE] Run an allowlisted command inside a guest, returning its captured
/// stdout/stderr/exit code. Routes to the LXC seam or the VM guest-agent backend
/// by the guest's kind. Admin-only and side-effecting — mirrors the `orca admin
/// lxc-exec` privilege boundary.
#[orca_tool(domain = "guest", verb = "exec", role = "admin")]
async fn guest_exec_run(args: GuestExecArgs, ctx: &ToolCtx) -> Result<ExecOutput> {
    let provider = provider_for(&args.id).await;
    if provider != PROVIDER_NAME && (args.mode != LxcExecMode::Run || args.updater.is_some()) {
        bail!("mode {:?} and updater are LXC-only", args.mode);
    }
    if provider == PROVIDER_NAME {
        let op = LxcExecOp {
            vmid: vmid_of(&args.id)?,
            argv: args.argv.clone(),
            mode: args.mode,
            updater: args.updater,
        };
        if let Some(node) = remote_owner(op.vmid, args.scope.as_deref(), ctx).await? {
            let deadline = crate::lxc_exec::helper_deadline(&op);
            let out = forward(
                <GuestExecRun as contract::OrcaToolDef>::NAME,
                &node,
                &args,
                deadline,
                ctx,
            )
            .await?;
            return Ok(serde_json::from_value(out)?);
        }
        return run_lxc(&op, args.timeout_ms).await;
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
    /// PVE endpoint the guest lives in. Only the VM/guest-agent backend needs it.
    #[arg(long)]
    pub scope: Option<String>,
    /// PVE node within the scope. Only the VM/guest-agent backend needs it; an
    /// LXC is written on the member the topology places it on.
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

/// [MUTATES STATE] Write a file into a guest — the confined `pct push` seam for an LXC, the
/// guest-agent `file-write` for a VM. Admin-only and side-effecting — mirrors the
/// `orca admin lxc-push` privilege boundary; the payload never rides argv.
#[orca_tool(domain = "guest", verb = "write_file", role = "admin")]
async fn guest_write_file(args: GuestWriteFileArgs, ctx: &ToolCtx) -> Result<()> {
    check_contents_parse(&args.path, args.contents.as_bytes(), args.allow_unparseable)?;
    let provider = provider_for(&args.id).await;
    if provider == PROVIDER_NAME
        && let Some(node) = remote_owner(vmid_of(&args.id)?, args.scope.as_deref(), ctx).await?
    {
        forward(
            <GuestWriteFile as contract::OrcaToolDef>::NAME,
            &node,
            &args,
            PUSH_FORWARD_DEADLINE,
            ctx,
        )
        .await?;
        return Ok(());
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
mod tests {
    use super::*;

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
    fn only_the_lxc_provider_is_routed_by_topology() {
        for kind in ["vm", "qemu"] {
            assert_ne!(provider_for_kind(Some(kind)), PROVIDER_NAME, "{kind}");
        }
        assert_eq!(provider_for_kind(Some("lxc")), PROVIDER_NAME);
    }

    fn peer(id: &str, name: &str, is_local: bool) -> contract::PeerRef {
        contract::PeerRef {
            id: id.into(),
            name: name.into(),
            is_local,
        }
    }

    #[test]
    fn the_node_resolves_only_to_a_member_of_that_name() {
        let peers = [
            peer("a", "thor.example.lan", false),
            peer("b", "loki", false),
            peer("c", "frigg", true),
        ];
        assert_eq!(member_named(&peers, "Thor").unwrap().id, "a");
        assert_eq!(member_named(&peers, "loki.").unwrap().id, "b");
        assert!(member_named(&peers, "frigg").is_err());
        assert!(member_named(&peers, "a").is_err());
        assert!(member_named(&peers, "10.0.0.5").is_err());
        let dup = [peer("a", "thor", false), peer("b", "THOR.lan", false)];
        assert!(member_named(&dup, "thor").is_err());
    }

    #[test]
    fn host_names_compare_the_same_on_both_sides() {
        assert_eq!(host_key(" Thor.Example.LAN. "), "thor");
        assert_eq!(host_key("thor"), host_key("THOR.lan"));
    }

    fn claim(id: &str, instance: &str, runs_on: Option<&str>) -> contract::topology::TopologyClaim {
        contract::topology::TopologyClaim {
            kind: "lxc".into(),
            id: id.into(),
            provider: "proxmox".into(),
            provider_instance: instance.into(),
            runs_on: runs_on.map(str::to_string),
            ..Default::default()
        }
    }

    #[test]
    fn the_owning_node_comes_from_the_topology() {
        let claims = [
            claim("120", "pve", Some("Thor.example.lan")),
            claim("120", "local", Some("thor")),
            claim("121", "pve", Some("loki")),
            contract::topology::TopologyClaim {
                kind: "vm".into(),
                ..claim("122", "pve", Some("frigg"))
            },
        ];
        assert_eq!(owner_from_claims(&claims, 120, None).unwrap(), "thor");
        assert_eq!(
            owner_from_claims(&claims, 121, Some("pve")).unwrap(),
            "loki"
        );
        assert!(owner_from_claims(&claims, 121, Some("other")).is_err());
        assert!(owner_from_claims(&claims, 122, None).is_err());
        assert!(owner_from_claims(&[claim("123", "pve", None)], 123, None).is_err());
    }

    #[test]
    fn a_vmid_on_two_clusters_needs_a_scope() {
        let claims = [
            claim("120", "a", Some("thor")),
            claim("120", "b", Some("odin")),
        ];
        let err = owner_from_claims(&claims, 120, None)
            .unwrap_err()
            .to_string();
        assert!(err.contains("more than one node"), "{err}");
        assert_eq!(owner_from_claims(&claims, 120, Some("b")).unwrap(), "odin");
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
