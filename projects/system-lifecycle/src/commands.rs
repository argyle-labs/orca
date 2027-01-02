use anyhow::{Context, Result};
use std::io::Write as _;

use crate::dev::{
    apply_update_dev, check_for_update_dev, clear_dev_source_in, read_dev_source_in,
    write_dev_source_in,
};
use crate::install::{InstallReport, cmd_install_report, cmd_uninstall_report};
use crate::sysadmin::{SystemKillOutput, kill_stale};
use backup::retention_tools::{RetentionSetArgs, RetentionSetOutput, apply_retention_set};
use contract::RemoteExec;
use contract::api::Mutation;
use contract::plan::{ExecutionPlan, PlannedChange};
use contract::resource::{SubResource, SubResourceDecl};
use mesh::systems::SystemKey;
use orca::tool_registry::cli::{CliOp, CliRunFuture};
use orca::tool_registry::resource::SubPostTool;
use std::sync::Arc;
use system::capability_tools::CapabilityRow;
use system::fleet::{PendingRestart, SystemUpdateOutput};
use system::update::{
    UpdateInfo, apply_binary, apply_update, build_target, check_for_update, current_binary_path,
    decode_verified_asset, fetch_release_asset, list_versions, no_peer_message, prune_check_cache,
    resolve_github_token,
};
use system::update_state::{Channel, read_channel_marker, write_channel_marker};

#[orca::object(
    args,
    copy,
    eq,
    default,
    rename_all = "snake_case",
    description = "The `system.install` action. Only `install` today; the enum keeps the six-verb `create{action=…}` shape and room to grow."
)]
pub enum SystemCreateAction {
    #[default]
    #[orca(description = "Install orca on this host.")]
    Install,
}

#[orca::object(
    aliases = snake,
    args,
    no_clone,
    description = "Args for [`system_create`]. `action` defaults to `install`; the rest do the user-level install. Pass `service_user` (and optional `home_dir` / `admin_pubkey`) to also provision a system service user with SSH access (Linux, root).",
)]
pub struct SystemInstallArgs {
    #[orca(default)]
    #[arg(long, value_enum, default_value = "install")]
    #[orca(description = "Which create action to run. Defaults to `install`.")]
    pub action: SystemCreateAction,
    #[orca(optional)]
    #[arg(long)]
    #[orca(
        description = "Service user name. When set, also runs the service-user bootstrap (`useradd`, group membership, linger, optional SSH key). Linux-only; no-op on macOS."
    )]
    pub service_user: Option<String>,
    #[orca(optional)]
    #[arg(long)]
    #[orca(
        description = "Home directory for the service user (default: `/var/lib/orca`). Ignored when `service_user` is unset."
    )]
    pub home_dir: Option<String>,
    #[orca(optional)]
    #[arg(long)]
    #[orca(
        description = "SSH pubkey to append to the service user's `authorized_keys`. Ignored when `service_user` is unset."
    )]
    pub admin_pubkey: Option<String>,
    #[orca(optional)]
    #[arg(long)]
    #[orca(
        description = "HTTP port the daemon supervisor should bind. Defaults to the workspace-wide `APP_REST_HTTP_PORT`."
    )]
    pub port: Option<u16>,
}

#[must_use]
pub fn system_create(args: SystemInstallArgs, ctx: &contract::ToolCtx) -> InstallReport {
    let SystemCreateAction::Install = args.action;
    let mut report = cmd_install_report(&ctx.config.env);
    if let Some(user) = &args.service_user {
        let home = args
            .home_dir
            .as_deref()
            .unwrap_or(crate::sysadmin::DEFAULT_SERVICE_HOME);
        match crate::sysadmin::bootstrap(args.admin_pubkey.clone(), user, home) {
            Ok(()) => report
                .done
                .push(format!("service user '{user}' (home: {home})")),
            Err(e) => report
                .errors
                .push(format!("service-user bootstrap failed: {e}")),
        }
    }
    let port = args.port.unwrap_or(crate::daemon::DEFAULT_HTTP_PORT);
    match crate::daemon::install(port, args.service_user, &ctx.config.env) {
        Ok(()) => report
            .done
            .push(format!("daemon supervisor installed on port {port}")),
        Err(e) => report
            .errors
            .push(format!("daemon supervisor install failed: {e}")),
    }
    report
}

#[orca::object(
    args,
    copy,
    eq,
    default,
    rename_all = "snake_case",
    description = "The `system.uninstall` action."
)]
pub enum SystemDeleteAction {
    #[default]
    #[orca(description = "Uninstall orca from this host (binary, MCP, symlinks, supervisor unit).")]
    Remove,
    #[orca(description = "Kill stale orca runtime processes so a binary swap is picked up.")]
    Kill,
}

#[orca::object(args, copy, verbatim)]
pub struct SystemDeleteArgs {
    #[orca(default)]
    #[arg(long, value_enum, default_value = "remove")]
    #[orca(description = "Which delete action to run. Defaults to `remove` (full uninstall).")]
    pub action: SystemDeleteAction,
}

#[orca::object(
    verbatim,
    no_clone,
    description = "Untagged so each variant serializes as its bare payload."
)]
#[orca(untagged)]
pub enum SystemDeleteOutput {
    Remove(InstallReport),
    Kill(SystemKillOutput),
}

#[must_use]
pub fn system_delete(args: SystemDeleteArgs, ctx: &contract::ToolCtx) -> SystemDeleteOutput {
    match args.action {
        SystemDeleteAction::Remove => {
            let mut report = cmd_uninstall_report(&ctx.config.env);
            match crate::daemon::uninstall_service(&ctx.config.env) {
                Ok(()) => report.done.push("daemon supervisor removed".to_owned()),
                Err(e) => report
                    .errors
                    .push(format!("daemon supervisor removal failed: {e}")),
            }
            SystemDeleteOutput::Remove(report)
        }
        SystemDeleteAction::Kill => SystemDeleteOutput::Kill(kill_stale()),
    }
}

pub(crate) fn bootstrap_command<A: clap::Args>(
    verb: &'static str,
    about: &'static str,
) -> clap::Command {
    A::augment_args(clap::Command::new(verb).about(about))
}

pub(crate) fn bootstrap_run<
    A: clap::FromArgMatches + Send + 'static,
    O: serde::Serialize + 'static,
>(
    m: &clap::ArgMatches,
    ctx: Arc<contract::ToolCtx>,
    run: fn(A, &contract::ToolCtx) -> Result<O>,
) -> CliRunFuture {
    let args = A::from_arg_matches(m);
    Box::pin(async move {
        let text = serde_json::to_string_pretty(&run(args?, &ctx)?)?;
        writeln!(std::io::stdout().lock(), "{text}")?;
        Ok(())
    })
}

const INSTALL_ABOUT: &str = "Install orca on this host before a daemon exists: the binary, PKI, every agent host, the daemon supervisor and, with `--service-user`, the service user.";

const UNINSTALL_ABOUT: &str = "Remove orca from this host (`--action remove`), or reap stale orca processes for a binary swap (`--action kill`).";

inventory::submit! {
    CliOp {
        domain: "system",
        verb: "install",
        summary: INSTALL_ABOUT,
        build: || bootstrap_command::<SystemInstallArgs>("install", INSTALL_ABOUT),
        run: |m, ctx, _| bootstrap_run(m, ctx, |a, ctx| Ok(system_create(a, ctx))),
    }
}

inventory::submit! {
    CliOp {
        domain: "system",
        verb: "uninstall",
        summary: UNINSTALL_ABOUT,
        build: || bootstrap_command::<SystemDeleteArgs>("uninstall", UNINSTALL_ABOUT),
        run: |m, ctx, _| bootstrap_run(m, ctx, |a, ctx| Ok(system_delete(a, ctx))),
    }
}

#[orca::object(
    args,
    verbatim,
    description = "Fetch an orca release for another system that cannot download it itself."
)]
pub struct FetchReleaseAssetArgs {
    #[orca(optional)]
    #[arg(long)]
    #[orca(
        description = "Release tag to fetch, with or without `v` prefix (e.g. `0.0.6-rc.15` or `v0.0.6-rc.15`). Optional — when omitted the holder resolves the channel's latest tag using its own GitHub token."
    )]
    pub version: Option<String>,
    #[arg(long)]
    #[orca(
        description = "Rust target triple of the requester (e.g. `x86_64-unknown-linux-gnu`, `aarch64-apple-darwin`). The holder may be on a different arch, so the caller MUST specify the asset they need."
    )]
    pub target: String,
    #[orca(optional)]
    #[arg(long)]
    #[orca(
        description = "Channel the requester wants the latest of (`stable` | `rc`). Required when `version` is omitted; ignored when `version` is present."
    )]
    pub channel: Option<String>,
}

#[orca::object(
    aliases = camel,
    default,
    verbatim,
    description = "Result of [`system_fetch_release_asset`]. `asset_b64` is base64-STANDARD of the raw binary bytes; `sha256` is the hex digest the holder verified against the release `.sha256` blob (callers MUST re-verify after decode before swapping).",
)]
pub struct FetchReleaseAssetOutput {
    pub asset_b64: String,
    pub sha256: String,
    pub version: String,
}

#[orca::object(plain, sub_of = "systems/release")]
#[derive(Debug, Clone, Copy)]
pub struct SystemsRelease;

impl SubResource for SystemsRelease {
    type Of = mesh::MeshInstance;
    type Body = FetchReleaseAssetArgs;
    type Output = FetchReleaseAssetOutput;

    fn post(
        key: SystemKey,
        body: FetchReleaseAssetArgs,
        ctx: &contract::ToolCtx,
    ) -> utils::BoxFuture<'_, Result<Mutation<FetchReleaseAssetOutput>>> {
        Box::pin(async move {
            if ctx.dry_run() {
                return Ok(Mutation::planned(
                    Self::TOOL.name,
                    "systems",
                    key.id.as_str(),
                    "a release binary would be downloaded".to_owned(),
                    "read",
                ));
            }
            Ok(Mutation::Applied {
                value: system_serve_release(body, ctx).await?,
            })
        })
    }
}

async fn release_from(
    peer_id: &str,
    body: FetchReleaseAssetArgs,
    ctx: &contract::ToolCtx,
) -> Result<FetchReleaseAssetOutput> {
    let key = SystemKey {
        id: peer_id.parse()?,
    };
    let args = orca::tool_registry::resource::PostArgs { key, body };
    match dispatch::cli::exec_remote::<SubPostTool<SystemsRelease>>(peer_id, args, ctx).await? {
        Mutation::Applied { value } => Ok(value),
        Mutation::Plan { .. } | Mutation::Unknown => {
            anyhow::bail!("{peer_id} answered the release with another shape")
        }
    }
}

async fn system_serve_release(
    args: FetchReleaseAssetArgs,
    ctx: &contract::ToolCtx,
) -> Result<FetchReleaseAssetOutput> {
    if let Some(req) = args
        .version
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        && req.trim_start_matches('v') == utils::build_info::version()
        && args.target == build_target()
    {
        let path = current_binary_path()?;
        let bytes =
            std::fs::read(&path).with_context(|| format!("read own binary {}", path.display()))?;
        let sha256 = utils::hash::sha256_hex(&bytes);
        return Ok(FetchReleaseAssetOutput {
            asset_b64: utils::encoding::base64_encode(&bytes),
            sha256,
            version: utils::build_info::version().to_owned(),
        });
    }

    let token = resolve_github_token(&ctx.config.env);
    let v_tag = match args
        .version
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(v) => v.to_owned(),
        None => channel_latest_version(args.channel.as_deref(), &token).await?,
    };
    let (bytes, sha256, version) = fetch_release_asset(&v_tag, &args.target, &token).await?;
    Ok(FetchReleaseAssetOutput {
        asset_b64: utils::encoding::base64_encode(&bytes),
        sha256,
        version,
    })
}

async fn channel_latest_version(channel: Option<&str>, token: &str) -> Result<String> {
    let ch_name = channel.unwrap_or("stable");
    let channel = Channel::from_marker(ch_name)
        .with_context(|| format!("unknown update channel `{ch_name}` (want stable or beta)"))?;
    let info = check_for_update(channel, token).await?.with_context(|| {
        format!("channel `{ch_name}` has no release newer than this peer to serve")
    })?;
    Ok(info.version)
}

const DEFAULT_VERSIONS_PER_PAGE: usize = 20;
const MAX_VERSIONS_PER_PAGE: usize = 100;

fn page_slice<T: Clone>(full: &[T], page: usize, per_page: usize) -> Vec<T> {
    full.iter()
        .skip(page.saturating_mul(per_page))
        .take(per_page)
        .cloned()
        .collect()
}

#[orca::object(
    aliases = camel,
    omit_empty,
    args,
    verbatim,
    description = "Update orca and its plugins, or change a system's name, addresses and packages.",
)]
pub struct SystemUpdateArgs {
    #[orca(optional)]
    #[arg(skip)]
    #[orca(
        description = "The system to update. Omit to update them ALL — every joined system's daemon, then every installed plugin on every one. Pass a system id to update exactly that one; orca resolves it and routes there itself, so this names the RESOURCE and is never a host selector (#647).\n\nHost-only args (hostname/fqdn/addressing/daemon/action/channel/ dev-source/release-source/…) configure THIS system and are rejected on a fleet-wide update rather than silently ignored."
    )]
    pub id: Option<system::system_id::SystemId>,

    #[orca(default)]
    #[arg(long, hide = true)]
    #[orca(
        description = "Act on THIS system only: never fan out, never forward. Internal — it is how the fan-out drives each of its legs, how the mesh liveness probe asks one system about itself, and the terminal spelling an id-addressed call is forwarded as. Because the hop carries it, a forwarded update cannot bounce onward, so no resolution loop is possible."
    )]
    pub self_only: bool,

    #[orca(optional)]
    #[arg(skip)]
    #[orca(
        description = "Transitional: `--scope` is gone. It was a caller-chosen mode standing in for addressing — omit `--id` for every system, pass one for a single system (#647). Rejected rather than ignored, because these args carry no `deny_unknown_fields`: a stale client sending `{\"scope\":\"host\"}` would otherwise be silently promoted from \"just me\" to \"the whole fleet\"."
    )]
    pub scope: Option<String>,

    #[orca(default)]
    #[arg(long = "fleet-option", value_enum)]
    #[orca(description = "Fleet scope only: roll modifiers. Repeat the flag to combine them.")]
    pub fleet_options: Vec<FleetOption>,

    #[orca(optional)]
    #[arg(long)]
    #[orca(
        description = "Switch update channel: stable | beta. On change, applies latest on the new channel. (For local hot-reload dev builds use `orca dev enable` — that is a separate mechanism, not an update channel.)"
    )]
    pub channel: Option<String>,

    #[orca(optional)]
    #[arg(long)]
    #[orca(
        description = "Apply a specific version (semver, leading `v` optional) as a one-shot — it does not pin, and never blocks a later update to latest. Omit to update to the channel latest. A daemon never updates itself; updates come from an operator, or from the rollout controller under the meerkat policy."
    )]
    pub version: Option<String>,

    #[orca(default)]
    #[arg(skip)]
    #[orca(
        description = "The sha256 digests `version` was verified with on the rollout controller. When set, the downloaded binary must match one of them, on the direct and the delegated fetch alike, and `version` is required."
    )]
    pub expected_digests: Vec<system::update::AssetDigest>,

    #[orca(default)]
    #[arg(skip)]
    #[orca(
        description = "Set by a controller that previews its legs with `dryRun`. A direct call (`self_only` unset) applies unless `dryRun`; a `self_only` leg applies only when this (or `version`) is set and `dryRun` is not, so a bare `self_only` probe never applies."
    )]
    pub dry_run_leg: bool,

    #[orca(optional)]
    #[arg(long)]
    #[orca(
        description = "Set the dev-source URL (orca fetches binaries from there instead of GitHub)."
    )]
    pub dev_source: Option<String>,

    #[orca(optional)]
    #[arg(long)]
    #[orca(
        description = "Set the release SOURCE the daemon lists + downloads updates from — for both the daemon self-update AND plugin installs (which derive their host from this same override). Pass a repo API base URL — GitHub `https://api.github.com/repos/<org>/<repo>` or a Gitea `http(s)://<host>/api/v1/repos/<org>/<repo>` — to pull from the canonical Gitea origin instead of the GitHub mirror (kills mirror-sync lag; every daemon can reach the Gitea origin, and its release reads are public). `http://` is allowed for an internal Gitea over the trusted LAN/mesh. The literal `github` (or `default`) clears the override back to the compiled-in GitHub default. Distinct from `dev_source` (hot-reload dev binaries) — this selects the RELEASE origin. Setting it only records the source: the call applies no update, so run a separate `systems.update.create` to roll."
    )]
    pub release_source: Option<String>,

    #[orca(optional)]
    #[arg(long)]
    #[orca(
        description = "Set the fleet plugin signature policy: `enforce` refuses a plugin release published without a `.minisig`; `warn` (the default) installs it with a warning, untrusted for privileged ops. A signature that does not verify is refused under both."
    )]
    pub plugin_signatures: Option<String>,

    #[orca(optional)]
    #[arg(long)]
    #[orca(
        description = "Zero-based page of the version list to return in `available_versions`. The list is channel-scoped and ordered most-recent-first; page 0 is the newest `versions_per_page` releases. `versions_total` reports the full count so callers can drive a pager. Omit → page 0."
    )]
    pub versions_page: Option<usize>,

    #[orca(optional)]
    #[arg(long)]
    #[orca(
        description = "Page size for the version list (default 20, capped at 100 — the GitHub listing window). Omit → 20."
    )]
    pub versions_per_page: Option<usize>,

    #[orca(optional)]
    #[arg(long, value_enum)]
    #[orca(
        description = "`channels` returns only the set of selectable channels (in `channels`) plus the host's current channel/version — skips the GitHub version listing entirely. Cheap, cacheable, no network. Ignored if a mutating arg is also present."
    )]
    pub view: Option<UpdateView>,

    #[orca(optional)]
    #[arg(long)]
    #[orca(
        description = "Change this host's OS hostname. Also updates `host.display_name` setting."
    )]
    pub hostname: Option<String>,

    #[orca(optional)]
    #[arg(long)]
    #[orca(description = "Set the host's FQDN setting (no DNS write — UI/peer-display only).")]
    pub fqdn: Option<String>,

    #[orca(optional)]
    #[arg(long)]
    #[orca(
        description = "Toggle local (loopback) operator login on THIS host. `true` (default when unset) accepts `orca sessions create`/MCP/REST login over loopback; `false` refuses it so only browser/remote signin remains. Per-instance security control — disabling it on a host with no browser signin path can lock you out, so re-enable requires an existing session."
    )]
    pub local_login: Option<bool>,

    #[orca(optional)]
    #[arg(long)]
    #[orca(description = "Manual LAN IPv4 override.")]
    pub lan_v4: Option<String>,

    #[orca(optional)]
    #[arg(long)]
    #[orca(description = "Manual LAN IPv6 override.")]
    pub lan_v6: Option<String>,

    #[orca(optional)]
    #[arg(long)]
    #[orca(description = "Manual Tailscale IPv4 override.")]
    pub tailscale_v4: Option<String>,

    #[orca(optional)]
    #[arg(long)]
    #[orca(description = "Manual Tailscale IPv6 override.")]
    pub tailscale_v6: Option<String>,

    #[orca(default)]
    #[arg(long = "host-action", value_enum)]
    #[orca(
        description = "THIS-system maintenance actions to run. Repeat the flag to combine them."
    )]
    pub host_actions: Vec<HostAction>,

    #[orca(optional)]
    #[arg(long)]
    #[orca(
        description = "Daemon action: \"stop\" (SIGTERM), \"park\" (SIGUSR1, release port), or \"reclaim\" (SIGUSR2, take port back)."
    )]
    pub daemon: Option<String>,

    #[orca(optional)]
    #[arg(long, value_enum)]
    #[orca(description = "What to update; the orca binary and host when omitted.")]
    pub component: Option<UpdateComponent>,

    #[orca(optional)]
    #[arg(long)]
    #[orca(description = "`component=web`: the exact route path to give an owner, e.g. `/`.")]
    pub web_path: Option<String>,

    #[orca(optional)]
    #[arg(long)]
    #[orca(description = "`component=web`: the provider to serve `webPath`.")]
    pub web_owner: Option<String>,

    #[orca(optional)]
    #[arg(long, value_enum)]
    #[orca(
        description = "Discrete update action. Omit for the default binary/host update flow. `enable_cap` / `disable_cap` / `recheck_cap` drive the per-host capability registry; `set_retention` writes retention knobs."
    )]
    pub action: Option<SystemUpdateAction>,

    #[orca(optional)]
    #[arg(long)]
    #[orca(
        description = "Capability provider name for `enable_cap` / `disable_cap` / `recheck_cap` (e.g. `docker`, `proxmox`)."
    )]
    pub name: Option<String>,

    #[orca(optional)]
    #[arg(long)]
    #[orca(description = "Operator-visible reason for `disable_cap`.")]
    pub reason: Option<String>,

    #[command(flatten)]
    #[orca(flatten)]
    #[orca(description = "Retention knobs for `action=set_retention`.")]
    pub retention: RetentionSetArgs,
}

#[orca::object(
    args,
    copy,
    eq,
    rename_all = "snake_case",
    description = "Modifiers for an update of every system."
)]
pub enum FleetOption {
    #[orca(
        description = "Resolve plugins to their newest PRERELEASE (`-rc`) rather than newest stable. Unset defaults to the daemon's update channel — a beta-channel host resolves prereleases automatically (#450) so a fleet already on `-rc` plugins isn't a no-op."
    )]
    Prerelease,
    #[orca(
        description = "Proceed even though another fleet roll holds the single-flight lock. For a genuinely stuck lock — a controller killed mid-roll whose lock has not yet aged out. It defeats the guarantee that the fleet is never updated concurrently (#616), so it is never the routine answer to \"already in flight\"."
    )]
    BreakLock,
    #[orca(
        description = "Skip the plugin phase entirely: roll the daemons and report their versions, leave plugins alone. Answering \"what version is every host on\" does not need the per-plugin probe that pushes the call past an MCP client's idle timeout (#626)."
    )]
    DaemonsOnly,
}

#[orca::object(
    args,
    copy,
    eq,
    rename_all = "snake_case",
    description = "Maintenance actions that act on THIS system."
)]
pub enum HostAction {
    #[orca(
        description = "Run the OS package upgrade (apt / apk / brew / unraid plugin). Stays a THIS-SYSTEM action even on a fleet-wide update (the fan-out updates orca daemons and plugins, not every peer's distro)."
    )]
    OsPackages,
    #[orca(
        description = "Force a re-detect of host addressing channels (LAN + Tailscale + settings overrides) through the `HostRefreshHook` registered at server startup."
    )]
    RefreshHost,
    #[orca(description = "Clear the dev-source URL.")]
    ClearDevSource,
}

#[orca::object(
    args,
    copy,
    eq,
    rename_all = "snake_case",
    description = "Narrowed response views for `systems.update.create`."
)]
pub enum UpdateView {
    #[orca(description = "Only the selectable channels plus the current channel/version.")]
    Channels,
}

impl SystemUpdateArgs {
    fn has_fleet_option(&self, option: FleetOption) -> bool {
        self.fleet_options.contains(&option)
    }

    fn has_host_action(&self, action: HostAction) -> bool {
        self.host_actions.contains(&action)
    }
}

const fn forwarded_leg(mut args: SystemUpdateArgs) -> SystemUpdateArgs {
    args.self_only = true;
    args.dry_run_leg = true;
    args
}

fn dry_run_unpreviewable_arg(args: &SystemUpdateArgs) -> Option<&'static str> {
    if args.has_host_action(HostAction::OsPackages) {
        return Some("os_packages");
    }
    fleet_incompatible_arg(args)
}

pub(crate) fn invalid_args(message: impl Into<String>) -> anyhow::Error {
    contract::OrcaError::invalid(message)
        .with_code(contract::ErrorCode::ArgsInvalid)
        .into()
}

fn release_source_conflict(args: &SystemUpdateArgs) -> Option<&'static str> {
    args.release_source.as_ref()?;
    [
        ("version", args.version.is_some()),
        ("expected_digests", !args.expected_digests.is_empty()),
        ("fleet_options", !args.fleet_options.is_empty()),
        ("os_packages", args.has_host_action(HostAction::OsPackages)),
    ]
    .into_iter()
    .find_map(|(name, present)| present.then_some(name))
}

fn fleet_incompatible_arg(args: &SystemUpdateArgs) -> Option<&'static str> {
    [
        ("hostname", args.hostname.is_some()),
        ("fqdn", args.fqdn.is_some()),
        ("lan_v4", args.lan_v4.is_some()),
        ("lan_v6", args.lan_v6.is_some()),
        ("tailscale_v4", args.tailscale_v4.is_some()),
        ("tailscale_v6", args.tailscale_v6.is_some()),
        ("daemon", args.daemon.is_some()),
        ("action", args.action.is_some()),
        ("local_login", args.local_login.is_some()),
        (
            "refresh_host",
            args.has_host_action(HostAction::RefreshHost),
        ),
        ("channel", args.channel.is_some()),
        ("dev_source", args.dev_source.is_some()),
        (
            "clear_dev_source",
            args.has_host_action(HostAction::ClearDevSource),
        ),
        ("release_source", args.release_source.is_some()),
        ("plugin_signatures", args.plugin_signatures.is_some()),
        ("expected_digests", !args.expected_digests.is_empty()),
    ]
    .into_iter()
    .find_map(|(name, present)| present.then_some(name))
}

#[orca::object(
    args,
    copy,
    eq,
    rename_all = "snake_case",
    description = "Discrete `systems.update.create` actions. `None` (the default) runs the binary/host update flow."
)]
pub enum SystemUpdateAction {
    #[orca(description = "Clear a `Disabled` capability row and immediately re-probe.")]
    EnableCap,
    #[orca(description = "Mark a capability provider `Disabled` (sticky across restarts).")]
    DisableCap,
    #[orca(description = "Force a fresh probe of one capability provider.")]
    RecheckCap,
    #[orca(description = "Set one or more retention knobs; returns the resolved policy.")]
    SetRetention,
}

#[orca::object(
    verbatim,
    description = "Untagged so the default (`action` omitted) `Update` variant serializes as a bare `SystemUpdateOutput` — preserving every existing wire decoder (the mesh `peer_update_state` cache decodes `SystemUpdateOutput` straight from a `{}` call)."
)]
#[orca(untagged)]
pub enum SystemUpdateResult {
    #[orca(
        description = "Every system (no `--id`). Ordered BEFORE `Update`: every `FleetUpdateOutput` field is required, so a single-system payload can never decode as `Fleet`, whereas `SystemUpdateOutput` is all-`default` and would swallow a fleet payload if it came first."
    )]
    Fleet(Box<system::fleet::FleetUpdateOutput>),
    #[orca(description = "`component=web`: the route table and the owner this call set.")]
    Web(crate::web_routes::WebRouteReport),
    Update(Box<SystemUpdateOutput>),
    Capability(CapabilityRow),
    Retention(RetentionSetOutput),
}

#[orca::object(
    args,
    copy,
    eq,
    rename_all = "snake_case",
    description = "What a system update changes."
)]
pub enum UpdateComponent {
    #[orca(description = "The orca binary, host identity and OS packages.")]
    Orca,
    #[orca(description = "Which provider serves each web route.")]
    Web,
}

#[orca::object(plain, sub_of = "systems/update")]
#[derive(Debug, Clone, Copy)]
pub struct SystemsUpdate;

impl SubResource for SystemsUpdate {
    type Of = mesh::MeshInstance;
    type Body = SystemUpdateArgs;
    type Output = SystemUpdateResult;
    const REQUIRED_ROLE: &'static str = "super-admin";

    fn preview(result: &SystemUpdateResult) -> Option<ExecutionPlan> {
        preview_update(Self::TOOL.name, result)
    }

    fn post(
        key: SystemKey,
        mut body: SystemUpdateArgs,
        ctx: &contract::ToolCtx,
    ) -> utils::BoxFuture<'_, Result<Mutation<SystemUpdateResult>>> {
        Box::pin(async move {
            let wanted = body.version.clone().filter(|_| ctx.dry_run());
            body.id = Some(key.id);
            let mut value = system_update(body, ctx).await?;
            if let (SystemUpdateResult::Update(out), Some(wanted)) = (&mut value, wanted) {
                out.update_available = Some(!same_version(&wanted, &out.current_version));
                out.latest = Some(wanted);
            }
            Ok(Mutation::Applied { value })
        })
    }
}

#[orca::object(plain, sub_of = "systems/roll")]
#[derive(Debug, Clone, Copy)]
pub struct SystemsRoll;

impl SubResource for SystemsRoll {
    type Of = mesh::MeshInstance;
    type Body = SystemUpdateArgs;
    type Output = SystemUpdateResult;
    const REQUIRED_ROLE: &'static str = "super-admin";

    fn preview(result: &SystemUpdateResult) -> Option<ExecutionPlan> {
        preview_update(Self::TOOL.name, result)
    }

    fn post(
        _key: SystemKey,
        mut body: SystemUpdateArgs,
        ctx: &contract::ToolCtx,
    ) -> utils::BoxFuture<'_, Result<Mutation<SystemUpdateResult>>> {
        Box::pin(async move {
            body.id = None;
            body.self_only = false;
            Ok(Mutation::Applied {
                value: system_update(body, ctx).await?,
            })
        })
    }
}

fn same_version(a: &str, b: &str) -> bool {
    a.trim_start_matches('v') == b.trim_start_matches('v')
}

fn preview_plan(tool: &str, summary: String, changes: Vec<PlannedChange>) -> ExecutionPlan {
    ExecutionPlan::generic(tool, contract::JsonAny::default()).detailed(summary, changes)
}

fn version_change(
    target: String,
    from: Option<&str>,
    to: Option<&str>,
    status: system::fleet::UpdateRowStatus,
    reason: Option<&str>,
) -> Option<PlannedChange> {
    use system::fleet::UpdateRowStatus;
    match status {
        UpdateRowStatus::UpdateAvailable => {
            Some(PlannedChange::new(target, "update").with_detail(format!(
                "{} → {}",
                from.unwrap_or("not installed"),
                to.unwrap_or("latest")
            )))
        }
        UpdateRowStatus::UpToDate | UpdateRowStatus::Updated => None,
        UpdateRowStatus::Blocked
        | UpdateRowStatus::Failed
        | UpdateRowStatus::Asleep
        | UpdateRowStatus::Pinned
        | UpdateRowStatus::Unknown => Some(
            PlannedChange::new(target, "skip")
                .with_detail(reason.unwrap_or("its version is unknown").to_owned()),
        ),
    }
}

fn preview_fleet(tool: &str, out: &system::fleet::FleetUpdateOutput) -> ExecutionPlan {
    let systems = out.systems.iter().filter_map(|row| {
        version_change(
            format!(
                "systems/{}",
                if row.id.is_empty() {
                    &row.host
                } else {
                    &row.id
                }
            ),
            row.current.as_deref(),
            row.target.as_deref(),
            row.status,
            row.reason.as_deref(),
        )
    });
    let plugins = out.plugins.iter().filter_map(|row| {
        version_change(
            format!("systems/{}/plugins/{}", row.host, row.name),
            row.installed.as_deref(),
            row.target.as_deref(),
            row.status,
            row.reason.as_deref(),
        )
    });
    let mut changes: Vec<PlannedChange> = systems.chain(plugins).collect();
    let updates = changes.iter().filter(|c| c.action == "update").count();
    if !out.systems.is_empty() {
        changes.extend(
            out.errors
                .iter()
                .map(|error| PlannedChange::new("systems", "skip").with_detail(error.clone())),
        );
    }
    let skips = changes.len() - updates;
    let plan = preview_plan(
        tool,
        format!("{updates} updates would be installed across the systems; {skips} are skipped"),
        changes,
    );
    if out.systems.is_empty() {
        return out
            .errors
            .iter()
            .fold(plan, |plan, error| plan.refuse("systems", error.clone()));
    }
    plan
}

fn preview_update(tool: &str, result: &SystemUpdateResult) -> Option<ExecutionPlan> {
    match result {
        SystemUpdateResult::Fleet(out) => Some(preview_fleet(tool, out)),
        SystemUpdateResult::Web(report) => {
            let changes = report
                .selected
                .iter()
                .map(|route| {
                    PlannedChange::new(route.path.clone(), "set owner")
                        .with_detail(route.active_owner.clone())
                })
                .collect();
            Some(preview_plan(tool, report.notes.join("; "), changes))
        }
        SystemUpdateResult::Update(out) => {
            let plan = match out.latest.as_deref() {
                Some(latest) if out.update_available == Some(true) => preview_plan(
                    tool,
                    format!("orca would move from {} to {latest}", out.current_version),
                    vec![
                        PlannedChange::new("orca", "update")
                            .with_detail(format!("{} → {latest}", out.current_version)),
                    ],
                ),
                _ => preview_plan(
                    tool,
                    format!("orca {} has no update to install", out.current_version),
                    Vec::new(),
                ),
            };
            Some(
                out.errors
                    .iter()
                    .fold(plan, |plan, error| plan.refuse("orca", error.clone())),
            )
        }
        SystemUpdateResult::Capability(_) | SystemUpdateResult::Retention(_) => None,
    }
}

pub async fn update_on(
    id: &system::system_id::SystemId,
    body: SystemUpdateArgs,
    ctx: &contract::ToolCtx,
) -> Result<SystemUpdateResult> {
    let key = SystemKey { id: id.clone() };
    let args = orca::tool_registry::resource::PostArgs { key, body };
    match dispatch::cli::exec_remote::<SubPostTool<SystemsUpdate>>(id, args, ctx).await? {
        Mutation::Applied { value } => {
            if let Ok(remote) = ctx.service::<Arc<dyn RemoteExec>>() {
                refresh_runtime(remote, id.to_string());
            }
            Ok(value)
        }
        Mutation::Plan { .. } | Mutation::Unknown => {
            anyhow::bail!("{id} answered its update with another shape")
        }
    }
}

fn refresh_runtime(remote: Arc<dyn RemoteExec>, peer: String) {
    utils::reactor::spawn_detached(async move {
        for delay_ms in [500u64, 2000, 5000, 10_000, 20_000] {
            tokio::time::sleep(std::time::Duration::from_millis(delay_ms)).await;
            if remote.refresh_peer_runtime(&peer).await.is_ok() {
                return;
            }
        }
    });
}

pub async fn update_at(
    t: &mesh::fleet_targets::Target,
    body: SystemUpdateArgs,
    ctx: &contract::ToolCtx,
) -> Result<SystemUpdateResult> {
    if t.is_local {
        return system_update(body, ctx).await;
    }
    update_on(&t.peer_id.parse()?, body, ctx).await
}

pub(crate) async fn system_update(
    args: SystemUpdateArgs,
    ctx: &contract::ToolCtx,
) -> Result<SystemUpdateResult> {
    if args.scope.is_some() {
        return Err(contract::OrcaError::invalid_field(
            "scope",
            "`scope` is gone: it chose a mode where an address belongs. Omit `--id` to \
             update every system, or pass `--id <system>` to update one (#647).",
        ));
    }

    if ctx.dry_run()
        && let Some(arg) = dry_run_unpreviewable_arg(&args)
    {
        return Err(contract::OrcaError::invalid_field(
            orca::tool_registry::camel_case(arg),
            format!(
                "system.update cannot preview `{arg}`; dryRun covers the daemon and plugin update only"
            ),
        ));
    }

    if let Some(arg) = release_source_conflict(&args) {
        return Err(contract::OrcaError::invalid_field(
            orca::tool_registry::camel_case(arg),
            format!(
                "`release_source` only records the release source and applies no update; drop \
                 `{arg}` and run it as a separate `system.update`"
            ),
        ));
    }

    if ctx.relayed() && !args.self_only {
        return Err(invalid_args(
            "system.update is addressed by --id; relayed fleet updates are refused",
        ));
    }

    let addressed = args.id.clone();
    let this_system = match (&addressed, args.self_only) {
        (_, true) => true,
        (Some(id), false) => {
            refuse_a_pinned_system(&id.to_string(), &args)?;
            if !crate::system::addresses_this_system(id, ctx)? {
                let leg = forwarded_leg(args);
                return update_on(id, leg, ctx).await;
            }
            true
        }
        (None, false) => false,
    };

    if this_system && args.component == Some(UpdateComponent::Web) {
        return Ok(SystemUpdateResult::Web(crate::web_routes::apply(
            args.web_path.as_deref(),
            args.web_owner.as_deref(),
            ctx.dry_run(),
        )?));
    }
    if !this_system && fleet_incompatible_arg(&args).is_none() {
        return update_every_system(&args, ctx).await;
    }
    if let Some(action) = args.action {
        return run_update_action(action, &args).await;
    }
    let local_id = system::host_identity::read_machine_id(&ctx.config.app_dir)?;
    Ok(SystemUpdateResult::Update(Box::new(
        run_system_update(args, &local_id, ctx).await?,
    )))
}

fn refuse_a_pinned_system(id: &str, args: &SystemUpdateArgs) -> Result<()> {
    if non_blank(args.version.as_deref()).is_some() {
        return Ok(());
    }
    crate::update_pin::pin_for(id)?.map_or(Ok(()), |pinned| {
        Err(invalid_args(format!(
            "{id} is pinned to {pinned}; clear the pin with `orca systems pin create \
             --id {id}`, or pass `--version` explicitly"
        )))
    })
}

async fn update_every_system(
    args: &SystemUpdateArgs,
    ctx: &contract::ToolCtx,
) -> Result<SystemUpdateResult> {
    let hook = ctx
        .service::<Arc<dyn system::fleet::FleetUpdateHook + Send + Sync>>()
        .map_err(|_| {
            anyhow::anyhow!(
                "no fleet-update hook registered on this context — updating every system \
                 needs the daemon's mesh wiring; run it against a running orca daemon \
                 (or pass `--id <system>` for a single system)"
            )
        })?;
    let lock = if args.has_fleet_option(FleetOption::BreakLock) {
        system::fleet::FleetLockPolicy::Break
    } else {
        system::fleet::FleetLockPolicy::Respect
    };
    let scope = if args.has_fleet_option(FleetOption::DaemonsOnly) {
        system::fleet::FleetUpdateScope::DaemonsOnly
    } else {
        system::fleet::FleetUpdateScope::DaemonsAndPlugins
    };
    let request = system::fleet::FleetUpdateRequest {
        execute: !ctx.dry_run(),
        version: non_blank(args.version.as_deref()).map(str::to_owned),
        prerelease: args.has_fleet_option(FleetOption::Prerelease),
        lock,
        scope,
    };
    let mut out = hook.fleet_update(request, ctx).await?;
    if args.has_host_action(HostAction::OsPackages) {
        match run_os_package_update().await {
            Ok(o) => out.notes.push(format!("os packages (local): {o}")),
            Err(e) => out.errors.push(format!("os packages failed: {e}")),
        }
    }
    Ok(SystemUpdateResult::Fleet(Box::new(out)))
}

async fn run_update_action(
    action: SystemUpdateAction,
    args: &SystemUpdateArgs,
) -> Result<SystemUpdateResult> {
    Ok(match action {
        SystemUpdateAction::EnableCap => SystemUpdateResult::Capability(
            system::capability::enable(require_cap_name(args)?)
                .await?
                .into(),
        ),
        SystemUpdateAction::DisableCap => {
            let name = require_cap_name(args)?;
            let reason = non_blank(args.reason.as_deref())
                .ok_or_else(|| anyhow::anyhow!("`reason` is required for action=disable_cap"))?;
            SystemUpdateResult::Capability(system::capability::disable(name, reason)?.into())
        }
        SystemUpdateAction::RecheckCap => SystemUpdateResult::Capability(
            system::capability::recheck(require_cap_name(args)?)
                .await?
                .into(),
        ),
        SystemUpdateAction::SetRetention => {
            SystemUpdateResult::Retention(apply_retention_set(&args.retention)?)
        }
    })
}

fn require_cap_name(args: &SystemUpdateArgs) -> Result<&str> {
    args.name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| anyhow::anyhow!("`name` is required for capability actions"))
}

#[derive(Default)]
struct UpdateLog {
    notes: Vec<String>,
    errors: Vec<String>,
}

impl UpdateLog {
    fn record(&mut self, outcome: Result<String>, failure: &str) {
        match outcome {
            Ok(note) => self.notes.push(note),
            Err(e) => self.errors.push(format!("{failure}: {e}")),
        }
    }
}

#[derive(Default)]
struct IdentityApplied {
    hostname: Option<String>,
    fqdn: Option<String>,
    addressing_set: Vec<String>,
}

fn non_blank(value: Option<&str>) -> Option<&str> {
    value.map(str::trim).filter(|s| !s.is_empty())
}

async fn run_system_update(
    args: SystemUpdateArgs,
    local_id: &str,
    ctx: &contract::ToolCtx,
) -> Result<SystemUpdateOutput> {
    let binary_intent = !ctx.dry_run()
        && args.release_source.is_none()
        && (!args.self_only || args.dry_run_leg || args.version.is_some());
    if binary_intent {
        refuse_a_pinned_system(local_id, &args)?;
    }
    prune_check_cache();
    let mut log = UpdateLog::default();

    apply_config_mutations(&args, &ctx.config.app_dir, &mut log)?;
    let identity = apply_host_identity(&args, &mut log).await;
    apply_daemon_signal(&args, &ctx.config.app_dir, &mut log);
    refresh_host_addressing(&args, ctx, &mut log);
    let os_package_result = apply_os_packages(&args, &mut log).await;

    let ch_marker = effective_channel();
    let token = resolve_github_token(&ctx.config.env);
    let dev_gate_skip = ctx.config.dev_mode.is_on() && args.version.is_none();
    let applied = if binary_intent && !dev_gate_skip {
        apply_binary_update(&args, ch_marker, &token, ctx, &mut log).await
    } else {
        None
    };

    let listing = list_version_page(&args, &ctx.config.app_dir, ch_marker, &token, &mut log).await;
    if !binary_intent
        && listing.update_available == Some(true)
        && let Some(l) = listing.latest.as_deref()
    {
        let current = utils::build_info::version();
        log.notes.push(if ctx.dry_run() {
            format!("dry-run: update available {current} → {l} (re-run without --dry-run to apply)")
        } else {
            format!("self_only probe: update available {current} → {l}")
        });
    }

    let pending_restart = system::update::read_pending_restart()
        .map(|(target, age_secs)| PendingRestart { target, age_secs });
    let (fetch_blocked, fetch_blocked_reason) = fetch_capability(&ctx.config.env);

    Ok(SystemUpdateOutput {
        current_version: utils::build_info::version().to_owned(),
        channel: ch_marker.as_str().to_owned(),
        channels: Channel::all()
            .iter()
            .map(|c| c.as_str().to_owned())
            .collect(),
        pinned_to: crate::update_pin::pin_for(local_id)?,
        available_versions: listing.page,
        versions_total: listing.total,
        versions_page: listing.page_index,
        versions_per_page: listing.per_page,
        latest: listing.latest,
        applied,
        hostname: identity.hostname.or_else(current_hostname),
        fqdn: identity.fqdn.or_else(current_fqdn),
        addressing_set: identity.addressing_set,
        os_package_result,
        notes: log.notes,
        errors: log.errors,
        pending_restart,
        update_available: listing.update_available,
        fetch_blocked: Some(fetch_blocked),
        fetch_blocked_reason,
    })
}

fn apply_config_mutations(
    args: &SystemUpdateArgs,
    app_dir: &std::path::Path,
    log: &mut UpdateLog,
) -> Result<()> {
    if let Some(raw) = non_blank(args.channel.as_deref()) {
        apply_channel(raw, log)?;
    }
    if let Some(src) = non_blank(args.dev_source.as_deref()) {
        write_dev_source_in(app_dir, src).context("write dev source")?;
        log.notes.push(format!("dev source set to {src}"));
    }
    if args.has_host_action(HostAction::ClearDevSource) {
        clear_dev_source_in(app_dir).context("clear dev source")?;
        log.notes.push("dev source cleared".into());
    }
    if let Some(raw) = args.release_source.as_deref().map(str::trim) {
        apply_release_source(raw, log);
    }
    if let Some(raw) = args.plugin_signatures.as_deref() {
        apply_plugin_signatures(raw, log);
    }
    Ok(())
}

fn apply_channel(raw: &str, log: &mut UpdateLog) -> Result<()> {
    if raw == "dev" {
        log.notes.push(
            "the `dev` update-channel is retired — use `orca dev enable` for a local \
             cargo-watch build (that is separate from stable/beta); channel unchanged"
                .into(),
        );
        return Ok(());
    }
    let prior = read_channel_marker().unwrap_or(Channel::Stable);
    let ch = Channel::from_marker(raw)
        .with_context(|| format!("unknown update channel `{raw}` (want stable or beta)"))?;
    write_channel_marker(&ch).context("write channel marker")?;
    if ch != prior {
        log.notes.push(format!("channel set to {}", ch.as_str()));
    }
    Ok(())
}

fn apply_release_source(raw: &str, log: &mut UpdateLog) {
    use system::release_source::ReleaseSource;
    let sources = match raw.to_ascii_lowercase().as_str() {
        "github" | "default" | "" => Ok(ReleaseSource::defaults()),
        _ if raw.starts_with("https://api.github.com/") => {
            format!("github={raw}").parse().map(|s| vec![s])
        }
        _ if raw.contains("://") => format!("gitea={raw}").parse().map(|s| vec![s]),
        _ => raw.parse().map(|s| vec![s]),
    };
    let sources = match sources {
        Ok(sources) => sources,
        Err(e) => {
            log.errors.push(format!("release_source: {e}"));
            return;
        }
    };
    let note = format!(
        "release sources set to {}",
        sources
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join(", ")
    );
    log.record(
        system::release_source::set(sources).map(|()| note),
        "write release source",
    );
}

fn apply_plugin_signatures(raw: &str, log: &mut UpdateLog) {
    use system_plugins::plugin_fetch::{SIGNATURE_POLICY_KEY, SignaturePolicy};
    let Ok(policy) = SignaturePolicy::parse(raw.trim()) else {
        log.errors.push(format!(
            "plugin_signatures must be `enforce` or `warn`, got `{raw}`"
        ));
        return;
    };
    let written = settings::set(SIGNATURE_POLICY_KEY, policy.as_str())
        .map(|()| format!("plugin signature policy set to {}", policy.as_str()));
    log.record(written, "write plugin signature policy");
}

async fn apply_host_identity(args: &SystemUpdateArgs, log: &mut UpdateLog) -> IdentityApplied {
    let mut applied = IdentityApplied::default();
    if let Some(name) = non_blank(args.hostname.as_deref()) {
        applied.hostname = apply_hostname(name, log).await;
    }
    if let Some(v) = non_blank(args.fqdn.as_deref()) {
        match settings::set("host.fqdn", v) {
            Ok(()) => {
                applied.fqdn = Some(v.to_owned());
                log.notes.push(format!("fqdn set to {v}"));
            }
            Err(e) => log.errors.push(format!("fqdn set failed: {e}")),
        }
    }
    if let Some(enabled) = args.local_login {
        let written = settings::set("auth.local_login_enabled", &enabled.to_string()).map(|()| {
            format!(
                "local login {}",
                if enabled { "enabled" } else { "disabled" }
            )
        });
        log.record(written, "local_login set failed");
    }
    for (label, val) in [
        ("lan_v4", args.lan_v4.as_deref()),
        ("lan_v6", args.lan_v6.as_deref()),
        ("tailscale_v4", args.tailscale_v4.as_deref()),
        ("tailscale_v6", args.tailscale_v6.as_deref()),
    ] {
        if let Some(v) = non_blank(val) {
            match db::pool::Db::process()
                .write(|c| db::host_addressing::upsert_host_addressing(c, label, v, "manual"))
            {
                Ok(()) => {
                    applied.addressing_set.push(format!("{label}={v}"));
                    log.notes.push(format!("{label} override = {v}"));
                }
                Err(e) => log.errors.push(format!("{label} set failed: {e}")),
            }
        }
    }
    applied
}

async fn apply_hostname(name: &str, log: &mut UpdateLog) -> Option<String> {
    if let Err(e) = set_os_hostname(name).await {
        log.errors.push(format!("hostname set failed: {e}"));
        return None;
    }
    if let Err(e) = settings::set("host.display_name", name) {
        log.errors
            .push(format!("write host.display_name setting: {e}"));
    }
    log.notes.push(format!("hostname set to {name}"));
    Some(name.to_owned())
}

fn apply_daemon_signal(args: &SystemUpdateArgs, app_dir: &std::path::Path, log: &mut UpdateLog) {
    let Some(action) = args.daemon.as_deref() else {
        return;
    };
    let state = utils::state::state_path_in(app_dir);
    let result = match action {
        "stop" => crate::daemon::stop(&state).map(|pid| format!("daemon stop sent (pid {pid})")),
        "park" => crate::daemon::park(&state).map(|pid| format!("daemon parked (pid {pid})")),
        "reclaim" => {
            crate::daemon::reclaim(&state).map(|pid| format!("daemon reclaim sent (pid {pid})"))
        }
        other => Err(anyhow::anyhow!(
            "daemon action '{other}' not one of: stop|park|reclaim"
        )),
    };
    log.record(result, "daemon action failed");
}

fn refresh_host_addressing(args: &SystemUpdateArgs, ctx: &contract::ToolCtx, log: &mut UpdateLog) {
    if !args.has_host_action(HostAction::RefreshHost) {
        return;
    }
    if let Ok(hook) = ctx.service::<Arc<dyn system::host::HostRefreshHook + Send + Sync>>()
        && let Err(e) = hook.refresh()
    {
        log.errors.push(format!("host refresh hook failed: {e}"));
    }
    log.notes
        .push("host addressing channels re-detected".to_owned());
}

async fn apply_os_packages(args: &SystemUpdateArgs, log: &mut UpdateLog) -> Option<String> {
    if !args.has_host_action(HostAction::OsPackages) {
        return None;
    }
    match run_os_package_update().await {
        Ok(out) => {
            log.notes.push(format!("os packages: {out}"));
            Some(out)
        }
        Err(e) => {
            log.errors.push(format!("os packages failed: {e}"));
            None
        }
    }
}

pub(crate) fn effective_channel() -> Channel {
    let stored = read_channel_marker().unwrap_or(Channel::Stable);
    let implied = Channel::from_version(utils::build_info::version());
    if stored == Channel::Beta || implied == Channel::Beta {
        Channel::Beta
    } else {
        Channel::Stable
    }
}

fn can_delegate(token: &str) -> bool {
    token.is_empty() && system::update::source_is_github()
}

async fn apply_binary_update(
    args: &SystemUpdateArgs,
    ch_marker: Channel,
    token: &str,
    ctx: &contract::ToolCtx,
    log: &mut UpdateLog,
) -> Option<String> {
    if args.version.is_none()
        && let Some(src) = read_dev_source_in(&ctx.config.app_dir)
    {
        return apply_from_dev_source(&src, log).await;
    }
    if let Some(ver) = non_blank(args.version.as_deref()) {
        if normalise_version(ver) == normalise_version(utils::build_info::version()) {
            log.notes
                .push(format!("already on {}", normalise_version(ver)));
            return None;
        }
        return apply_one_shot_version(
            OneShot {
                version: ver,
                pinned: &args.expected_digests,
            },
            ch_marker,
            token,
            ctx,
            log,
        )
        .await;
    }
    if !args.expected_digests.is_empty() {
        log.errors
            .push("expected digests need an explicit version to pin".to_owned());
        return None;
    }
    apply_channel_latest(ch_marker, token, ctx, log).await
}

async fn apply_from_dev_source(src: &str, log: &mut UpdateLog) -> Option<String> {
    match check_for_update_dev(src).await {
        Ok(Some(v)) => match apply_update_dev(src).await {
            Ok(()) => {
                log.notes.push(format!("applied dev-source v{v}"));
                Some(v)
            }
            Err(e) => {
                log.errors.push(format!("dev-source apply failed: {e}"));
                None
            }
        },
        Ok(None) => {
            log.notes.push("dev-source: already up to date".into());
            None
        }
        Err(e) => {
            log.errors.push(format!("dev-source check failed: {e}"));
            None
        }
    }
}

#[derive(Clone, Copy)]
struct OneShot<'a> {
    version: &'a str,
    pinned: &'a [system::update::AssetDigest],
}

async fn apply_one_shot_version(
    shot: OneShot<'_>,
    ch_marker: Channel,
    token: &str,
    ctx: &contract::ToolCtx,
    log: &mut UpdateLog,
) -> Option<String> {
    let normalised = normalise_version(shot.version);
    match apply_specific_version(&ch_marker, &normalised, token, &ctx.config.env, shot.pinned).await
    {
        Ok(v) => {
            log.notes.push(format!("applied v{v}"));
            Some(v)
        }
        Err(e) if can_delegate(token) => {
            let failed = format!("apply {normalised} failed ({e})");
            let delegated = Delegated {
                version: Some(&normalised),
                pinned: shot.pinned,
            };
            delegate_after_failure(delegated, ch_marker, ctx, &failed, log).await
        }
        Err(e) => {
            log.errors.push(format!("apply {normalised} failed: {e}"));
            None
        }
    }
}

async fn apply_channel_latest(
    ch_marker: Channel,
    token: &str,
    ctx: &contract::ToolCtx,
    log: &mut UpdateLog,
) -> Option<String> {
    match check_for_update(ch_marker, token).await {
        Ok(Some(info)) => match apply_update(&info, token, &ctx.config.env).await {
            Ok(()) => {
                log.notes.push(format!("applied v{}", info.version));
                Some(info.version)
            }
            Err(e) if can_delegate(token) => {
                let failed = format!("apply failed ({e})");
                delegate_after_failure(Delegated::LATEST, ch_marker, ctx, &failed, log).await
            }
            Err(e) => {
                log.errors.push(format!("apply failed: {e}"));
                None
            }
        },
        Ok(None) => {
            log.notes
                .push(format!("already up to date on {}", ch_marker.as_str()));
            None
        }
        Err(e) if can_delegate(token) => {
            match delegate_fetch_and_apply(Delegated::LATEST, &ch_marker, ctx).await {
                Ok(Some(v)) => {
                    log.notes
                        .push(format!("applied v{v} (via delegate-on-miss)"));
                    Some(v)
                }
                Ok(None) => {
                    log.notes
                        .push("delegate-on-miss: already up to date".into());
                    None
                }
                Err(de) => {
                    log.errors
                        .push(format!("check failed ({e}); delegate failed: {de}"));
                    None
                }
            }
        }
        Err(e) => {
            log.errors.push(format!("check failed: {e}"));
            None
        }
    }
}

#[derive(Clone, Copy)]
struct Delegated<'a> {
    version: Option<&'a str>,
    pinned: &'a [system::update::AssetDigest],
}

impl Delegated<'_> {
    const LATEST: Self = Self {
        version: None,
        pinned: &[],
    };
}

async fn delegate_after_failure(
    request: Delegated<'_>,
    ch_marker: Channel,
    ctx: &contract::ToolCtx,
    failed: &str,
    log: &mut UpdateLog,
) -> Option<String> {
    match delegate_fetch_and_apply(request, &ch_marker, ctx).await {
        Ok(Some(v)) => {
            log.notes
                .push(format!("applied v{v} (via delegate after direct fail)"));
            Some(v)
        }
        Ok(None) => {
            log.notes.push(format!("{failed}; delegate: up to date"));
            None
        }
        Err(de) => {
            log.errors.push(format!("{failed}; delegate failed: {de}"));
            None
        }
    }
}

struct VersionListing {
    page: Vec<system::update::VersionEntry>,
    total: usize,
    page_index: usize,
    per_page: usize,
    latest: Option<String>,
    update_available: Option<bool>,
}

async fn list_version_page(
    args: &SystemUpdateArgs,
    home: &std::path::Path,
    ch_marker: Channel,
    token: &str,
    log: &mut UpdateLog,
) -> VersionListing {
    let per_page = args
        .versions_per_page
        .unwrap_or(DEFAULT_VERSIONS_PER_PAGE)
        .clamp(1, MAX_VERSIONS_PER_PAGE);
    let page_index = args.versions_page.unwrap_or(0);
    let full_versions = if args.view == Some(UpdateView::Channels) {
        Vec::new()
    } else {
        list_versions(Some(home), ch_marker, token)
            .await
            .unwrap_or_else(|e| {
                log.errors.push(format!("list versions failed: {e}"));
                Vec::new()
            })
    };
    let latest = full_versions.first().map(|v| v.tag.clone());
    let update_available = latest
        .as_deref()
        .map(|l| system::update_state::is_update_available(utils::build_info::version(), l));
    VersionListing {
        page: page_slice(&full_versions, page_index, per_page),
        total: full_versions.len(),
        page_index,
        per_page,
        latest,
        update_available,
    }
}

fn current_hostname() -> Option<String> {
    settings::get("host.display_name")
        .ok()
        .flatten()
        .filter(|v| !v.trim().is_empty())
        .or_else(|| Some(system::host::os_hostname()))
}

fn current_fqdn() -> Option<String> {
    settings::get("host.fqdn")
        .ok()
        .flatten()
        .filter(|v| !v.trim().is_empty())
}

pub(crate) fn fetch_capability(env: &contract::config::OrcaEnv) -> (bool, Option<String>) {
    if !system::update::source_is_github() || !resolve_github_token(env).is_empty() {
        return (false, None);
    }
    let Ok(peers) = db::pool::Db::process().read(db::mesh::peerdb::list_peers) else {
        return (false, None);
    };
    if peers.iter().any(|p| p.departed_at.is_none()) {
        return (false, None);
    }
    (true, Some(no_peer_message()))
}

async fn delegate_fetch_and_apply(
    request: Delegated<'_>,
    channel: &Channel,
    ctx: &contract::ToolCtx,
) -> Result<Option<String>> {
    let digests = request.pinned;
    let pinned = request
        .version
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .map(normalise_version);
    let target = build_target().to_owned();

    let candidates: Vec<db::mesh::peerdb::PeerRow> = db::pool::Db::process()
        .read(db::mesh::peerdb::list_peers)
        .context("list paired peers")?
        .into_iter()
        .filter(|p| p.departed_at.is_none())
        .collect();
    if candidates.is_empty() {
        anyhow::bail!(no_peer_message());
    }

    ctx.service::<Arc<dyn RemoteExec>>()
        .context("no RemoteExec transport registered for delegate fetch")?;

    let mut errs: Vec<String> = Vec::new();
    for peer in &candidates {
        let args = FetchReleaseAssetArgs {
            version: pinned.clone(),
            target: target.clone(),
            channel: Some(channel.as_str().to_owned()),
        };
        let out = match release_from(&peer.peer_id, args, ctx).await {
            Ok(o) => o,
            Err(e) => {
                errs.push(format!("{}: {e}", peer.peer_hostname));
                continue;
            }
        };
        let bytes = match decode_verified_asset(&out.asset_b64, &out.sha256) {
            Ok(b) => b,
            Err(e) => {
                errs.push(format!("{}: {e:#}", peer.peer_hostname));
                continue;
            }
        };
        if let Some(want) = pinned.as_deref()
            && normalise_version(&out.version) != want
        {
            errs.push(format!(
                "{}: served {} when {want} was pinned",
                peer.peer_hostname, out.version
            ));
            continue;
        }
        if let Err(e) = system::update::require_pinned(&bytes, digests) {
            errs.push(format!("{}: {e}", peer.peer_hostname));
            continue;
        }
        if let Err(e) = apply_binary(&bytes, &out.version, &ctx.config.env) {
            errs.push(format!("{}: apply_binary: {e}", peer.peer_hostname));
            continue;
        }
        return Ok(Some(out.version));
    }
    anyhow::bail!(
        "all {} delegate peers failed: {}",
        candidates.len(),
        errs.join("; ")
    );
}

pub(crate) fn normalise_version(v: &str) -> String {
    if v.starts_with('v') {
        v.to_owned()
    } else {
        format!("v{v}")
    }
}

async fn apply_specific_version(
    channel: &Channel,
    pinned_v_tag: &str,
    token: &str,
    env: &contract::config::OrcaEnv,
    digests: &[system::update::AssetDigest],
) -> Result<String> {
    let info = find_release_by_tag(channel, pinned_v_tag, token)
        .await?
        .with_context(|| format!("no release found for {pinned_v_tag}"))?;
    system::update::apply_update_pinned(&info, token, env, digests).await?;
    Ok(info.version)
}

fn resolve_asset_name(
    asset_names: &[&str],
    app: &str,
    version: &str,
    candidates: &[String],
) -> Option<String> {
    candidates.iter().find_map(|triple| {
        let versioned = format!("{app}-{version}-{triple}");
        let legacy = format!("{app}-{triple}");
        asset_names
            .iter()
            .find(|n| **n == versioned)
            .or_else(|| asset_names.iter().find(|n| **n == legacy))
            .map(ToString::to_string)
    })
}

fn release_fetch_error(status: u16, v_tag: &str, api: &str, is_github: bool) -> String {
    let mut msg = format!("release {v_tag} not found at {api} (HTTP {status})");
    if is_github {
        msg.push_str(
            ". The GitHub mirror syncs git tags but not release assets — point orca \
             at the Gitea release source: `orca settings patch --release-source \
             <gitea-api-base>` (e.g. http://<gitea-host>:3000/api/v1/repos/argyle-labs/orca)",
        );
    }
    msg
}

async fn find_release_by_tag(
    _channel: &Channel,
    v_tag: &str,
    token: &str,
) -> Result<Option<UpdateInfo>> {
    use contract::config::APP_NAME;
    let api = system::update::release_api_base();
    let token = if system::update::source_is_github() {
        token
    } else {
        ""
    };
    let url = format!("{api}/releases/tags/{v_tag}");
    let client = net::http::shared();
    let user_agent = format!("{APP_NAME}/{}", utils::build_info::version());
    let req = client
        .get(url)
        .header("Accept", "application/vnd.github+json")
        .header("X-GitHub-Api-Version", "2022-11-28")
        .header("User-Agent", &user_agent);
    let req = if token.is_empty() {
        req
    } else {
        req.bearer(token)
    };
    let resp = req.send().await.context("fetch release by tag")?;
    if !(200..300).contains(&resp.status) {
        anyhow::bail!(release_fetch_error(
            resp.status,
            v_tag,
            &api,
            system::update::source_is_github()
        ));
    }
    let release: system::update::Release = resp
        .json()
        .with_context(|| format!("parse release json for {v_tag} at {api}"))?;
    let stripped = release.tag_name.trim_start_matches('v').to_owned();
    let build_target = build_target();
    let candidates = system_plugins::release_targets::linux_asset_candidates(build_target);
    let names: Vec<&str> = release.assets.iter().map(|a| a.name.as_str()).collect();
    let asset_name =
        resolve_asset_name(&names, APP_NAME, &stripped, &candidates).with_context(|| {
            format!(
                "no asset for {v_tag} matching any of {candidates:?} (versioned or legacy) at {api}"
            )
        })?;
    let asset = release
        .assets
        .iter()
        .find(|a| a.name == asset_name)
        .with_context(|| format!("asset {asset_name} vanished from the {v_tag} asset list"))?;
    let checksum_name = format!("{}.sha256", asset.name);
    let checksum_url = release
        .assets
        .iter()
        .find(|a| a.name == checksum_name)
        .map(|a| a.url.clone())
        .with_context(|| format!("no checksum asset {checksum_name} for {v_tag}"))?;
    Ok(Some(UpdateInfo {
        version: stripped,
        asset_url: system::update::localize_asset_url(&asset.url),
        checksum_url: system::update::localize_asset_url(&checksum_url),
    }))
}

async fn set_os_hostname(name: &str) -> Result<()> {
    if name.is_empty() || name.contains(char::is_whitespace) {
        anyhow::bail!("invalid hostname");
    }
    let name = name.to_owned();
    utils::task::blocking(
        || "hostname".to_owned(),
        move || -> Result<()> {
            #[cfg(target_os = "linux")]
            {
                let st = utils::command::new("hostnamectl")
                    .args(["set-hostname", &name])
                    .status()
                    .context("invoke hostnamectl")?;
                anyhow::ensure!(st.success(), "hostnamectl exited with {st}");
            }
            #[cfg(target_os = "macos")]
            {
                for key in ["HostName", "LocalHostName", "ComputerName"] {
                    let st = utils::command::new("scutil")
                        .args(["--set", key, &name])
                        .status()
                        .with_context(|| format!("invoke scutil --set {key}"))?;
                    anyhow::ensure!(st.success(), "scutil --set {key} exited with {st}");
                }
            }
            #[cfg(not(any(target_os = "linux", target_os = "macos")))]
            {
                let _ = name;
                anyhow::bail!("hostname set unsupported on this platform");
            }
            Ok(())
        },
    )
    .await?
}

async fn run_os_package_update() -> Result<String> {
    utils::task::blocking(
        || "os package update".to_owned(),
        || -> Result<String> {
            let run = |cmd: &str, args: &[&str]| -> Result<String> {
                let out = utils::cmd::run_checked(utils::command::new(cmd).args(args), cmd)?;
                let tail = String::from_utf8_lossy(&out.stdout)
                    .lines()
                    .rev()
                    .take(20)
                    .collect::<Vec<_>>()
                    .into_iter()
                    .rev()
                    .collect::<Vec<_>>()
                    .join("\n");
                Ok(tail)
            };
            let Some(mgr) = OsPackageManager::detect(which) else {
                anyhow::bail!("{}", OsPackageManager::unsupported_message())
            };
            let mut tail = String::new();
            for (cmd, args) in mgr.apply_plan() {
                tail = run(cmd, args)?;
            }
            if mgr.stages_only() {
                tail = format!(
                    "{tail}\n\n[staged] {} wrote a new deployment. The running system is UNCHANGED \
                 until it is rebooted; orca does not reboot a host to finish an OS update.",
                    mgr.label()
                );
            }
            Ok(tail)
        },
    )
    .await?
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OsPackageManager {
    AptGet,
    Apk,
    Brew,
    Pacman,
    RpmOstree,
}

impl OsPackageManager {
    pub fn detect(available: impl Fn(&str) -> bool) -> Option<Self> {
        for (probe, mgr) in [
            ("rpm-ostree", Self::RpmOstree),
            ("apt-get", Self::AptGet),
            ("pacman", Self::Pacman),
            ("apk", Self::Apk),
            ("brew", Self::Brew),
        ] {
            if available(probe) {
                return Some(mgr);
            }
        }
        None
    }

    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::AptGet => "apt-get",
            Self::Apk => "apk",
            Self::Brew => "brew",
            Self::Pacman => "pacman",
            Self::RpmOstree => "rpm-ostree",
        }
    }

    #[must_use]
    pub const fn stages_only(self) -> bool {
        matches!(self, Self::RpmOstree)
    }

    #[must_use]
    pub fn apply_plan(self) -> Vec<(&'static str, &'static [&'static str])> {
        match self {
            Self::AptGet => vec![
                ("apt-get", &["update"][..]),
                ("apt-get", &["upgrade", "-y"]),
            ],
            Self::Apk => vec![("apk", &["update"][..]), ("apk", &["upgrade"])],
            Self::Brew => vec![("brew", &["update"][..]), ("brew", &["upgrade"])],
            Self::Pacman => vec![("pacman", &["-Syu", "--noconfirm"][..])],
            Self::RpmOstree => vec![("rpm-ostree", &["upgrade"][..])],
        }
    }

    #[must_use]
    pub fn unsupported_message() -> String {
        format!(
            "no supported package manager found ({})",
            ["apt-get", "apk", "brew", "pacman", "rpm-ostree"].join("/")
        )
    }
}

fn which(cmd: &str) -> bool {
    utils::command::new("sh")
        .args(["-c", &format!("command -v {cmd}")])
        .output()
        .is_ok_and(|o| o.status.success())
}

pub async fn startup_update_check(env: contract::config::OrcaEnv) {
    let token = resolve_github_token(&env);
    let channel = read_channel_marker().unwrap_or(Channel::Stable);
    if let Ok(Some(info)) = check_for_update(channel, &token).await {
        crate::console::say!(
            "[orca] update available: v{} on '{}' — run `orca systems update create --id <this-id>` to upgrade",
            info.version,
            channel.as_str()
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use system::update::VersionEntry;

    fn host_with(present: &'static [&'static str]) -> impl Fn(&str) -> bool {
        move |c| present.contains(&c)
    }

    #[test]
    fn an_atomic_host_is_never_treated_as_a_package_host() {
        let bazzite = OsPackageManager::detect(host_with(&["rpm-ostree", "rpm", "brew"]));
        assert_eq!(bazzite, Some(OsPackageManager::RpmOstree));
        assert!(
            OsPackageManager::RpmOstree.stages_only(),
            "an image upgrade is staged, so it must not report as applied"
        );
    }

    #[test]
    fn a_rolling_release_upgrade_is_never_partial() {
        let cachyos = OsPackageManager::detect(host_with(&["pacman"]));
        assert_eq!(cachyos, Some(OsPackageManager::Pacman));

        let plan = OsPackageManager::Pacman.apply_plan();
        assert_eq!(
            plan.len(),
            1,
            "one full transaction, never refresh-then-act"
        );
        assert!(plan[0].1.contains(&"-Syu"));
        for (_, args) in &plan {
            assert!(
                !args.iter().any(|a| *a == "-Sy" || *a == "-S"),
                "a partial-upgrade invocation must not be reachable: {args:?}"
            );
        }
        assert!(!OsPackageManager::Pacman.stages_only());
    }

    #[test]
    fn staging_never_includes_a_reboot() {
        for mgr in [
            OsPackageManager::RpmOstree,
            OsPackageManager::Pacman,
            OsPackageManager::AptGet,
            OsPackageManager::Apk,
            OsPackageManager::Brew,
        ] {
            for (cmd, args) in mgr.apply_plan() {
                assert_ne!(cmd, "reboot", "{mgr:?} must not reboot");
                assert!(
                    !args.iter().any(|a| a.contains("reboot")),
                    "{mgr:?} passes no reboot flag: {args:?}"
                );
            }
        }
    }

    #[test]
    fn the_previously_supported_hosts_are_unchanged() {
        assert_eq!(
            OsPackageManager::detect(host_with(&["apt-get"])),
            Some(OsPackageManager::AptGet)
        );
        assert_eq!(
            OsPackageManager::detect(host_with(&["apk"])),
            Some(OsPackageManager::Apk)
        );
        assert_eq!(
            OsPackageManager::detect(host_with(&["brew"])),
            Some(OsPackageManager::Brew)
        );
        assert_eq!(OsPackageManager::detect(host_with(&[])), None);
        assert!(OsPackageManager::unsupported_message().contains("pacman"));
        assert!(OsPackageManager::unsupported_message().contains("rpm-ostree"));
    }

    #[test]
    fn normalise_version_adds_v_prefix() {
        assert_eq!(normalise_version("0.0.4"), "v0.0.4");
        assert_eq!(normalise_version("v0.0.4"), "v0.0.4");
        assert_eq!(normalise_version("0.0.4-rc.3"), "v0.0.4-rc.3");
    }

    #[test]
    fn release_fetch_error_github_has_mirror_hint() {
        let api = "https://api.example.com/repos/argyle-labs/orca";
        let msg = release_fetch_error(404, "v0.1.9-rc.37", api, true);
        assert!(msg.contains("not found"));
        assert!(msg.contains(api));
        assert!(msg.contains("--release-source"));
    }

    #[test]
    fn release_fetch_error_non_github_omits_mirror_hint() {
        let api = "http://gitea.example/api/v1/repos/argyle-labs/orca";
        let msg = release_fetch_error(404, "v0.1.9-rc.37", api, false);
        assert!(msg.contains("not found"));
        assert!(msg.contains(api));
        assert!(!msg.contains("--release-source"));
    }

    fn musl_candidates() -> Vec<String> {
        system_plugins::release_targets::linux_asset_candidates("x86_64-unknown-linux-musl")
    }

    #[test]
    fn resolve_asset_prefers_musl_when_present() {
        let names = [
            "orca-x86_64-unknown-linux-musl",
            "orca-x86_64-unknown-linux-gnu",
        ];
        assert_eq!(
            resolve_asset_name(&names, "orca", "0.1.9-rc.37", &musl_candidates()).as_deref(),
            Some("orca-x86_64-unknown-linux-musl")
        );
    }

    #[test]
    fn resolve_asset_falls_back_to_gnu_when_musl_absent() {
        let names = [
            "orca-x86_64-unknown-linux-gnu",
            "orca-x86_64-unknown-linux-gnu.sha256",
        ];
        assert_eq!(
            resolve_asset_name(&names, "orca", "0.1.9-rc.37", &musl_candidates()).as_deref(),
            Some("orca-x86_64-unknown-linux-gnu")
        );
    }

    #[test]
    fn resolve_asset_prefers_versioned_over_legacy() {
        let names = [
            "orca-x86_64-unknown-linux-musl",
            "orca-0.1.9-rc.37-x86_64-unknown-linux-musl",
        ];
        assert_eq!(
            resolve_asset_name(&names, "orca", "0.1.9-rc.37", &musl_candidates()).as_deref(),
            Some("orca-0.1.9-rc.37-x86_64-unknown-linux-musl")
        );
    }

    #[test]
    fn resolve_asset_none_when_no_candidate_present() {
        let names = ["orca-aarch64-apple-darwin", "checksums.sha256"];
        assert_eq!(
            resolve_asset_name(&names, "orca", "0.1.9-rc.37", &musl_candidates()),
            None
        );
    }

    #[test]
    fn system_update_output_decodes_older_peer_response() {
        let older_peer_json = r#"{
            "applied": "v0.0.5-rc.3",
            "notes": ["binary swapped"],
            "errors": []
        }"#;
        let decoded: SystemUpdateOutput = serde_json::from_str(older_peer_json).unwrap();
        assert_eq!(decoded.applied.as_deref(), Some("v0.0.5-rc.3"));
        assert_eq!(decoded.notes, vec!["binary swapped".to_owned()]);
        assert!(decoded.errors.is_empty());
        assert!(decoded.current_version.is_empty());
        assert!(decoded.channel.is_empty());
        assert!(decoded.available_versions.is_empty());
    }

    #[test]
    fn the_mesh_update_probe_decodes_as_a_self_only_update() {
        let decoded: SystemUpdateArgs =
            serde_json::from_str(mesh::peer_info::SELF_UPDATE_PROBE_ARGS).unwrap();
        assert!(decoded.self_only);
    }

    #[test]
    fn no_peer_message_names_the_remedy() {
        let msg = no_peer_message();
        assert!(msg.contains("no paired mesh member"));
        assert!(msg.contains("github_token"));
    }

    #[test]
    fn system_update_output_decodes_empty_object() {
        let decoded: SystemUpdateOutput = serde_json::from_str("{}").unwrap();
        assert!(decoded.applied.is_none());
        assert!(decoded.errors.is_empty());
    }

    #[test]
    fn require_cap_name_returns_trimmed_name() {
        let args = SystemUpdateArgs {
            name: Some("  docker  ".to_owned()),
            ..Default::default()
        };
        assert_eq!(require_cap_name(&args).unwrap(), "docker");
    }

    #[test]
    fn require_cap_name_errors_when_missing() {
        let args = SystemUpdateArgs::default();
        let err = require_cap_name(&args).unwrap_err().to_string();
        assert!(err.contains("`name` is required"), "{err}");
    }

    #[test]
    fn require_cap_name_errors_when_blank() {
        let args = SystemUpdateArgs {
            name: Some("   ".to_owned()),
            ..Default::default()
        };
        assert!(require_cap_name(&args).is_err());
    }

    #[test]
    fn which_finds_sh() {
        assert!(which("sh"), "`sh` must resolve on any POSIX host");
    }

    #[test]
    fn which_rejects_nonexistent_command() {
        assert!(!which("orca-definitely-not-a-real-binary-xyzzy"));
    }

    #[test]
    fn normalise_version_leaves_bare_v() {
        assert_eq!(normalise_version("v"), "v");
        assert_eq!(normalise_version("version1"), "version1");
    }

    #[tokio::test]
    async fn set_os_hostname_rejects_empty() {
        let err = set_os_hostname("").await.unwrap_err().to_string();
        assert!(err.contains("invalid hostname"), "{err}");
    }

    #[tokio::test]
    async fn set_os_hostname_rejects_whitespace() {
        assert!(set_os_hostname("bad name").await.is_err());
        assert!(set_os_hostname("tab\tname").await.is_err());
    }

    #[test]
    fn create_action_defaults_to_install() {
        assert_eq!(SystemCreateAction::default(), SystemCreateAction::Install);
    }

    #[test]
    fn delete_action_defaults_to_remove() {
        assert_eq!(SystemDeleteAction::default(), SystemDeleteAction::Remove);
    }

    #[test]
    fn update_action_serializes_snake_case() {
        let cases = [
            (SystemUpdateAction::EnableCap, "\"enable_cap\""),
            (SystemUpdateAction::DisableCap, "\"disable_cap\""),
            (SystemUpdateAction::RecheckCap, "\"recheck_cap\""),
            (SystemUpdateAction::SetRetention, "\"set_retention\""),
        ];
        for (variant, wire) in cases {
            assert_eq!(serde_json::to_string(&variant).unwrap(), wire);
            let back: SystemUpdateAction = serde_json::from_str(wire).unwrap();
            assert_eq!(back, variant);
        }
    }

    #[test]
    fn delete_action_serializes_snake_case() {
        assert_eq!(
            serde_json::to_string(&SystemDeleteAction::Kill).unwrap(),
            "\"kill\""
        );
        let back: SystemDeleteAction = serde_json::from_str("\"remove\"").unwrap();
        assert_eq!(back, SystemDeleteAction::Remove);
    }

    #[test]
    fn update_result_update_variant_serializes_bare() {
        let out = SystemUpdateOutput {
            current_version: "0.0.9".to_owned(),
            channel: "beta".to_owned(),
            ..Default::default()
        };
        let result = SystemUpdateResult::Update(Box::new(out));
        let json = serde_json::to_string(&result).unwrap();
        assert!(json.contains("\"current_version\":\"0.0.9\""), "{json}");
        assert!(json.contains("\"channel\":\"beta\""), "{json}");
        assert!(!json.contains("\"Update\""), "{json}");
    }

    #[test]
    fn delete_output_kill_serializes_as_bare_payload() {
        let out = SystemDeleteOutput::Kill(SystemKillOutput {
            killed_patterns: vec!["mcp-serve".to_owned()],
        });
        let json = serde_json::to_string(&out).unwrap();
        assert!(!json.contains("\"Kill\""), "{json}");
        assert!(
            json.contains("\"killedPatterns\":[\"mcp-serve\"]"),
            "{json}"
        );
    }

    #[test]
    fn pending_restart_round_trips() {
        let pr = PendingRestart {
            target: "0.0.9".to_owned(),
            age_secs: 42,
        };
        let json = serde_json::to_string(&pr).unwrap();
        let back: PendingRestart = serde_json::from_str(&json).unwrap();
        assert_eq!(back.target, "0.0.9");
        assert_eq!(back.age_secs, 42);
        let partial: PendingRestart = serde_json::from_str(r#"{"target":"x"}"#).unwrap();
        assert_eq!(partial.age_secs, 0);
    }

    #[test]
    fn fetch_release_asset_output_defaults_empty() {
        let out = FetchReleaseAssetOutput::default();
        assert!(out.asset_b64.is_empty());
        assert!(out.sha256.is_empty());
        assert!(out.version.is_empty());
    }

    #[test]
    fn update_args_empty_object_is_readonly_probe() {
        let args: SystemUpdateArgs = serde_json::from_str("{}").unwrap();
        assert!(args.channel.is_none());
        assert!(args.version.is_none());
        assert!(args.host_actions.is_empty());
        assert!(args.action.is_none());
    }

    #[test]
    fn update_args_parses_action_and_name() {
        let args: SystemUpdateArgs =
            serde_json::from_str(r#"{"action":"disable_cap","name":"docker","reason":"maint"}"#)
                .unwrap();
        assert_eq!(args.action, Some(SystemUpdateAction::DisableCap));
        assert_eq!(require_cap_name(&args).unwrap(), "docker");
        assert_eq!(args.reason.as_deref(), Some("maint"));
    }

    #[test]
    fn require_cap_name_errors_when_only_reason_present() {
        let args = SystemUpdateArgs {
            reason: Some("maintenance".to_owned()),
            ..Default::default()
        };
        assert!(require_cap_name(&args).is_err());
    }

    #[test]
    fn normalise_version_empty_gets_v_prefix() {
        assert_eq!(normalise_version(""), "v");
    }

    #[test]
    fn create_action_serializes_snake_case() {
        assert_eq!(
            serde_json::to_string(&SystemCreateAction::Install).unwrap(),
            "\"install\""
        );
        let back: SystemCreateAction = serde_json::from_str("\"install\"").unwrap();
        assert_eq!(back, SystemCreateAction::Install);
    }

    #[test]
    fn delete_action_remove_round_trips() {
        assert_eq!(
            serde_json::to_string(&SystemDeleteAction::Remove).unwrap(),
            "\"remove\""
        );
        let back: SystemDeleteAction = serde_json::from_str("\"kill\"").unwrap();
        assert_eq!(back, SystemDeleteAction::Kill);
    }

    #[test]
    fn install_args_empty_object_defaults_to_install() {
        let args: SystemInstallArgs = serde_json::from_str("{}").unwrap();
        assert_eq!(args.action, SystemCreateAction::Install);
        assert!(args.service_user.is_none());
        assert!(args.home_dir.is_none());
        assert!(args.admin_pubkey.is_none());
        assert!(args.port.is_none());
    }

    #[test]
    fn install_args_parses_service_user_bundle() {
        let args: SystemInstallArgs = serde_json::from_str(
            r#"{"serviceUser":"orca","homeDir":"/var/lib/orca","adminPubkey":"ssh-ed25519 AAAA","port":8099}"#,
        )
        .unwrap();
        assert_eq!(args.service_user.as_deref(), Some("orca"));
        assert_eq!(args.home_dir.as_deref(), Some("/var/lib/orca"));
        assert_eq!(args.admin_pubkey.as_deref(), Some("ssh-ed25519 AAAA"));
        assert_eq!(args.port, Some(8099));
    }

    #[test]
    fn install_args_omits_none_fields_on_serialize() {
        let args = SystemInstallArgs::default();
        let json = serde_json::to_string(&args).unwrap();
        assert!(json.contains("\"action\":\"install\""), "{json}");
        assert!(!json.contains("service_user"), "{json}");
        assert!(!json.contains("port"), "{json}");
    }

    #[test]
    fn delete_args_empty_object_defaults_to_remove() {
        let args: SystemDeleteArgs = serde_json::from_str("{}").unwrap();
        assert_eq!(args.action, SystemDeleteAction::Remove);
    }

    #[test]
    fn delete_args_parses_kill() {
        let args: SystemDeleteArgs = serde_json::from_str(r#"{"action":"kill"}"#).unwrap();
        assert_eq!(args.action, SystemDeleteAction::Kill);
    }

    #[test]
    fn delete_output_remove_serializes_as_bare_report() {
        let out = SystemDeleteOutput::Remove(InstallReport {
            done: vec!["daemon supervisor removed".to_owned()],
            skipped: vec![],
            errors: vec![],
        });
        let json = serde_json::to_string(&out).unwrap();
        assert!(!json.contains("\"Remove\""), "{json}");
        assert!(
            json.contains("\"done\":[\"daemon supervisor removed\"]"),
            "{json}"
        );
        assert!(json.contains("\"skipped\":[]"), "{json}");
        assert!(json.contains("\"errors\":[]"), "{json}");
    }

    #[test]
    fn update_result_capability_serializes_bare_camel_case() {
        let row = CapabilityRow {
            provider: "docker".to_owned(),
            state: "disabled".to_owned(),
            last_probed: 1_700_000_000,
            reason: Some("maintenance".to_owned()),
            detail: None,
        };
        let result = SystemUpdateResult::Capability(row);
        let json = serde_json::to_string(&result).unwrap();
        assert!(!json.contains("\"Capability\""), "{json}");
        assert!(json.contains("\"provider\":\"docker\""), "{json}");
        assert!(json.contains("\"state\":\"disabled\""), "{json}");
        assert!(json.contains("\"lastProbed\":1700000000"), "{json}");
        assert!(json.contains("\"reason\":\"maintenance\""), "{json}");
    }

    #[test]
    fn fetch_release_args_parses_all_fields() {
        let args: FetchReleaseAssetArgs = serde_json::from_str(
            r#"{"version":"v0.0.6-rc.15","target":"x86_64-unknown-linux-gnu","channel":"beta"}"#,
        )
        .unwrap();
        assert_eq!(args.version.as_deref(), Some("v0.0.6-rc.15"));
        assert_eq!(args.target, "x86_64-unknown-linux-gnu");
        assert_eq!(args.channel.as_deref(), Some("beta"));
    }

    #[test]
    fn fetch_release_args_defaults_version_and_channel_none() {
        let args: FetchReleaseAssetArgs =
            serde_json::from_str(r#"{"target":"aarch64-apple-darwin"}"#).unwrap();
        assert!(args.version.is_none());
        assert!(args.channel.is_none());
        assert_eq!(args.target, "aarch64-apple-darwin");
    }

    #[test]
    fn fetch_release_output_round_trips_with_values() {
        let out = FetchReleaseAssetOutput {
            asset_b64: "QUJD".to_owned(),
            sha256: "deadbeef".to_owned(),
            version: "0.0.9".to_owned(),
        };
        let json = serde_json::to_string(&out).unwrap();
        let back: FetchReleaseAssetOutput = serde_json::from_str(&json).unwrap();
        assert_eq!(back.asset_b64, "QUJD");
        assert_eq!(back.sha256, "deadbeef");
        assert_eq!(back.version, "0.0.9");
    }

    #[test]
    fn update_output_serializes_all_populated_fields() {
        let out = SystemUpdateOutput {
            current_version: "0.0.8".to_owned(),
            channel: "stable".to_owned(),
            addressing_set: vec!["lan_v4=10.0.0.2".to_owned()],
            hostname: Some("host-a".to_owned()),
            fqdn: Some("host-a.example".to_owned()),
            os_package_result: Some("upgraded".to_owned()),
            update_available: Some(true),
            notes: vec!["applied v0.0.8".to_owned()],
            ..Default::default()
        };
        let json = serde_json::to_string(&out).unwrap();
        assert!(
            json.contains("\"addressing_set\":[\"lan_v4=10.0.0.2\"]"),
            "{json}"
        );
        assert!(json.contains("\"hostname\":\"host-a\""), "{json}");
        assert!(json.contains("\"fqdn\":\"host-a.example\""), "{json}");
        assert!(
            json.contains("\"os_package_result\":\"upgraded\""),
            "{json}"
        );
        assert!(json.contains("\"update_available\":true"), "{json}");
        assert!(json.contains("\"pinned_to\":null"), "{json}");
    }

    #[test]
    fn update_output_default_is_all_empty() {
        let out = SystemUpdateOutput::default();
        assert!(out.current_version.is_empty());
        assert!(out.channel.is_empty());
        assert!(out.channels.is_empty());
        assert!(out.pinned_to.is_none());
        assert!(out.available_versions.is_empty());
        assert_eq!(out.versions_total, 0);
        assert_eq!(out.versions_page, 0);
        assert_eq!(out.versions_per_page, 0);
        assert!(out.latest.is_none());
        assert!(out.applied.is_none());
        assert!(out.hostname.is_none());
        assert!(out.fqdn.is_none());
        assert!(out.addressing_set.is_empty());
        assert!(out.os_package_result.is_none());
        assert!(out.notes.is_empty());
        assert!(out.errors.is_empty());
        assert!(out.pending_restart.is_none());
        assert!(out.update_available.is_none());
    }

    fn v(tag: &str) -> VersionEntry {
        VersionEntry {
            tag: tag.into(),
            ..Default::default()
        }
    }

    #[test]
    fn page_slice_returns_requested_window() {
        let full = vec![v("a"), v("b"), v("c"), v("d"), v("e")];
        let p0 = page_slice(&full, 0, 2);
        assert_eq!(
            p0.iter().map(|e| e.tag.clone()).collect::<Vec<_>>(),
            ["a", "b"]
        );
        let p1 = page_slice(&full, 1, 2);
        assert_eq!(
            p1.iter().map(|e| e.tag.clone()).collect::<Vec<_>>(),
            ["c", "d"]
        );
        let p2 = page_slice(&full, 2, 2);
        assert_eq!(p2.iter().map(|e| e.tag.clone()).collect::<Vec<_>>(), ["e"]);
    }

    #[test]
    fn page_slice_past_end_is_empty_not_panic() {
        let full = vec![v("a"), v("b")];
        assert!(page_slice(&full, 5, 10).is_empty());
        assert!(page_slice(&full, usize::MAX, 10).is_empty());
    }

    #[test]
    fn page_slice_per_page_larger_than_len_returns_all() {
        let full = vec![v("a"), v("b")];
        assert_eq!(page_slice(&full, 0, 100).len(), 2);
    }

    #[test]
    fn update_output_exposes_channels_and_pagination_on_wire() {
        let out = SystemUpdateOutput {
            channels: vec!["stable".into(), "beta".into()],
            versions_total: 42,
            versions_page: 1,
            versions_per_page: 20,
            ..Default::default()
        };
        let json = serde_json::to_string(&out).unwrap();
        assert!(
            json.contains("\"channels\":[\"stable\",\"beta\"]"),
            "{json}"
        );
        assert!(json.contains("\"versions_total\":42"), "{json}");
        assert!(json.contains("\"versions_page\":1"), "{json}");
        assert!(json.contains("\"versions_per_page\":20"), "{json}");
        assert!(!json.contains("dev_source"), "{json}");
    }

    #[test]
    fn update_args_parses_versions_pagination_and_list_channels() {
        let args: SystemUpdateArgs =
            serde_json::from_str(r#"{"versionsPage":2,"versionsPerPage":5,"view":"channels"}"#)
                .unwrap();
        assert_eq!(args.versions_page, Some(2));
        assert_eq!(args.versions_per_page, Some(5));
        assert_eq!(args.view, Some(UpdateView::Channels));
    }

    #[test]
    fn update_args_parses_identity_and_addressing() {
        let args: SystemUpdateArgs = serde_json::from_str(
            r#"{"hostname":"nas-12","fqdn":"nas-12.lan","lanV4":"10.0.0.5","lanV6":"fe80::1","tailscaleV4":"100.64.0.1","tailscaleV6":"fd00::1"}"#,
        )
        .unwrap();
        assert_eq!(args.hostname.as_deref(), Some("nas-12"));
        assert_eq!(args.fqdn.as_deref(), Some("nas-12.lan"));
        assert_eq!(args.lan_v4.as_deref(), Some("10.0.0.5"));
        assert_eq!(args.lan_v6.as_deref(), Some("fe80::1"));
        assert_eq!(args.tailscale_v4.as_deref(), Some("100.64.0.1"));
        assert_eq!(args.tailscale_v6.as_deref(), Some("fd00::1"));
    }

    #[test]
    fn update_args_parses_channel_version_devsource_daemon() {
        let args: SystemUpdateArgs = serde_json::from_str(
            r#"{"channel":"beta","version":"0.0.9","devSource":"http://x/","hostActions":["clear_dev_source","os_packages","refresh_host"],"daemon":"park"}"#,
        )
        .unwrap();
        assert_eq!(args.channel.as_deref(), Some("beta"));
        assert_eq!(args.version.as_deref(), Some("0.0.9"));
        assert_eq!(args.dev_source.as_deref(), Some("http://x/"));
        assert_eq!(args.daemon.as_deref(), Some("park"));
        assert_eq!(
            args.host_actions,
            [
                HostAction::ClearDevSource,
                HostAction::OsPackages,
                HostAction::RefreshHost
            ]
        );
    }

    #[test]
    fn update_args_flattens_retention_knobs() {
        let args: SystemUpdateArgs = serde_json::from_str(
            r#"{"action":"set_retention","days":30,"maxMb":512,"maxRows":10000,"peer":"peer-1"}"#,
        )
        .unwrap();
        assert_eq!(args.action, Some(SystemUpdateAction::SetRetention));
        assert_eq!(args.retention.days, Some(30.0));
        assert_eq!(args.retention.max_mb, Some(512.0));
        assert_eq!(args.retention.max_rows, Some(10000));
        assert_eq!(args.retention.peer.as_deref(), Some("peer-1"));
    }

    #[test]
    fn update_result_decodes_bare_empty_object_as_update() {
        let decoded: SystemUpdateResult = serde_json::from_str("{}").unwrap();
        match decoded {
            SystemUpdateResult::Update(out) => {
                assert!(out.current_version.is_empty());
                assert!(out.applied.is_none());
            }
            SystemUpdateResult::Fleet(_)
            | SystemUpdateResult::Capability(_)
            | SystemUpdateResult::Retention(_)
            | SystemUpdateResult::Web(_) => panic!("expected Update variant"),
        }
    }

    #[test]
    fn update_result_decodes_full_output_as_update() {
        let json = r#"{"currentVersion":"0.0.9","channel":"beta","applied":"0.0.9","notes":["applied v0.0.9"]}"#;
        let decoded: SystemUpdateResult = serde_json::from_str(json).unwrap();
        match decoded {
            SystemUpdateResult::Update(out) => {
                assert_eq!(out.current_version, "0.0.9");
                assert_eq!(out.channel, "beta");
                assert_eq!(out.applied.as_deref(), Some("0.0.9"));
                assert_eq!(out.notes, vec!["applied v0.0.9".to_owned()]);
            }
            SystemUpdateResult::Fleet(_)
            | SystemUpdateResult::Capability(_)
            | SystemUpdateResult::Retention(_)
            | SystemUpdateResult::Web(_) => panic!("expected Update variant"),
        }
    }

    #[test]
    fn update_args_parses_local_login_true_and_false() {
        let on: SystemUpdateArgs = serde_json::from_str(r#"{"localLogin":true}"#).unwrap();
        assert_eq!(on.local_login, Some(true));
        let off: SystemUpdateArgs = serde_json::from_str(r#"{"localLogin":false}"#).unwrap();
        assert_eq!(off.local_login, Some(false));
        let unset: SystemUpdateArgs = serde_json::from_str("{}").unwrap();
        assert!(unset.local_login.is_none());
    }

    #[test]
    fn update_args_reason_preserved_and_name_trimmed() {
        let args: SystemUpdateArgs = serde_json::from_str(
            r#"{"action":"disable_cap","name":"  proxmox  ","reason":"scheduled maintenance"}"#,
        )
        .unwrap();
        assert_eq!(require_cap_name(&args).unwrap(), "proxmox");
        assert_eq!(args.reason.as_deref(), Some("scheduled maintenance"));
    }

    #[test]
    fn update_args_parses_enable_cap() {
        let args: SystemUpdateArgs =
            serde_json::from_str(r#"{"action":"enable_cap","name":"proxmox"}"#).unwrap();
        assert_eq!(args.action, Some(SystemUpdateAction::EnableCap));
        assert_eq!(require_cap_name(&args).unwrap(), "proxmox");
    }

    #[test]
    fn pending_restart_clone_and_debug() {
        let pr = PendingRestart {
            target: "0.0.9".to_owned(),
            age_secs: 7,
        };
        let cloned = pr.clone();
        assert_eq!(cloned.target, pr.target);
        assert_eq!(cloned.age_secs, pr.age_secs);
        assert!(format!("{pr:?}").contains("0.0.9"));
    }

    #[test]
    fn update_result_retention_serializes_bare_camel_case() {
        use backup::retention_tools::{RetentionSetOutput, RetentionView};
        let out = RetentionSetOutput {
            effective: RetentionView {
                peer_id: Some("peer-1".to_owned()),
                days: 30.0,
                max_mb: Some(512.0),
                max_rows: 10_000,
                scheduler_runs_per_job: None,
                session_events_days: None,
            },
        };
        let result = SystemUpdateResult::Retention(out);
        let json = serde_json::to_string(&result).unwrap();
        assert!(!json.contains("\"Retention\""), "{json}");
        assert!(json.contains("\"effective\""), "{json}");
        assert!(json.contains("\"peerId\":\"peer-1\""), "{json}");
        assert!(json.contains("\"maxMb\":512"), "{json}");
        assert!(json.contains("\"maxRows\":10000"), "{json}");
        assert!(!json.contains("schedulerRunsPerJob"), "{json}");
    }

    #[test]
    fn require_cap_name_errors_when_absent() {
        let args = SystemUpdateArgs::default();
        let err = require_cap_name(&args).unwrap_err().to_string();
        assert!(err.contains("`name` is required"), "got: {err}");
    }

    #[test]
    fn which_detects_present_and_absent_commands() {
        assert!(which("sh"));
        assert!(!which("orca-nonexistent-command-xyz-123"));
    }

    #[test]
    fn create_and_delete_action_defaults() {
        assert_eq!(SystemCreateAction::default(), SystemCreateAction::Install);
        assert_eq!(SystemDeleteAction::default(), SystemDeleteAction::Remove);
    }

    #[test]
    fn system_update_action_serializes_snake_case() {
        assert_eq!(
            serde_json::to_string(&SystemUpdateAction::EnableCap).unwrap(),
            "\"enable_cap\""
        );
        assert_eq!(
            serde_json::to_string(&SystemUpdateAction::DisableCap).unwrap(),
            "\"disable_cap\""
        );
        assert_eq!(
            serde_json::to_string(&SystemUpdateAction::RecheckCap).unwrap(),
            "\"recheck_cap\""
        );
        assert_eq!(
            serde_json::to_string(&SystemUpdateAction::SetRetention).unwrap(),
            "\"set_retention\""
        );
        let back: SystemUpdateAction = serde_json::from_str("\"recheck_cap\"").unwrap();
        assert_eq!(back, SystemUpdateAction::RecheckCap);
    }

    #[test]
    fn fetch_release_asset_output_roundtrips() {
        let out = FetchReleaseAssetOutput {
            asset_b64: "YWJj".to_owned(),
            sha256: "deadbeef".to_owned(),
            version: "0.0.6-rc.1".to_owned(),
        };
        let json = serde_json::to_string(&out).unwrap();
        let back: FetchReleaseAssetOutput = serde_json::from_str(&json).unwrap();
        assert_eq!(back.asset_b64, "YWJj");
        assert_eq!(back.sha256, "deadbeef");
        assert_eq!(back.version, "0.0.6-rc.1");
    }

    #[test]
    fn system_update_result_update_variant_is_bare_output() {
        let out = SystemUpdateOutput {
            current_version: "9.9.9".to_owned(),
            channel: "beta".to_owned(),
            ..Default::default()
        };
        let res = SystemUpdateResult::Update(Box::new(out));
        let json = serde_json::to_string(&res).unwrap();
        assert!(json.contains("\"current_version\":\"9.9.9\""));
        assert!(!json.contains("Update"));
        match serde_json::from_str::<SystemUpdateResult>(&json).unwrap() {
            SystemUpdateResult::Update(b) => {
                assert_eq!(b.current_version, "9.9.9");
                assert_eq!(b.channel, "beta");
            }
            SystemUpdateResult::Fleet(_)
            | SystemUpdateResult::Capability(_)
            | SystemUpdateResult::Retention(_)
            | SystemUpdateResult::Web(_) => panic!("expected Update variant"),
        }
    }

    fn serve_ctx() -> contract::ToolCtx {
        let ctx = contract::ToolCtx::new(Arc::new(contract::config::Config::isolated()));
        std::fs::write(ctx.config.app_dir.join("machine_id"), utils::id::new())
            .expect("seed machine_id");
        ctx
    }

    async fn in_scratch_db<T>(run: impl Future<Output = T>) -> T {
        db::with_db_path(scratch_db_path("ctx"), run).await
    }

    #[tokio::test]
    async fn serve_release_fast_path_serves_own_binary() {
        in_scratch_db(async {
            let args = FetchReleaseAssetArgs {
                version: Some(utils::build_info::version().to_owned()),
                target: build_target().to_owned(),
                channel: None,
            };
            let ctx = serve_ctx();
            let out = system_serve_release(args, &ctx)
                .await
                .expect("fast path serves own binary");
            assert_eq!(out.version, utils::build_info::version());
            assert!(!out.asset_b64.is_empty());
            let bytes = utils::encoding::base64_decode(&out.asset_b64).expect("valid base64");
            assert!(!bytes.is_empty(), "own binary must have content");
            assert_eq!(utils::hash::sha256_hex(&bytes), out.sha256);
        })
        .await;
    }

    #[tokio::test]
    async fn serve_release_fast_path_tolerates_v_prefix() {
        in_scratch_db(async {
            let args = FetchReleaseAssetArgs {
                version: Some(format!("v{}", utils::build_info::version())),
                target: build_target().to_owned(),
                channel: None,
            };
            let ctx = serve_ctx();
            let out = system_serve_release(args, &ctx)
                .await
                .expect("v-prefixed current version still hits fast path");
            assert_eq!(out.version, utils::build_info::version());
            assert_eq!(
                utils::hash::sha256_hex(&utils::encoding::base64_decode(&out.asset_b64).unwrap()),
                out.sha256
            );
        })
        .await;
    }

    fn scratch_db_path(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "orca-deleg-{tag}-{}-{}",
            std::process::id(),
            utils::id::new()
        ));
        std::fs::create_dir_all(&dir).expect("create scratch db dir");
        dir.join("orca.db")
    }

    #[tokio::test]
    async fn delegate_fetch_and_apply_errors_when_no_peers_at_all() {
        let ctx = serve_ctx();
        let dbp = scratch_db_path("empty");
        let err = db::with_db_path(dbp, async {
            delegate_fetch_and_apply(
                Delegated {
                    version: Some("0.0.9"),
                    pinned: &[],
                },
                &Channel::Stable,
                &ctx,
            )
            .await
        })
        .await
        .expect_err("empty peer set must bail before any network call");
        let msg = err.to_string();
        assert!(msg.contains("no paired mesh member"), "{msg}");
    }

    #[derive(Default)]
    struct RecordingFleet(std::sync::Mutex<Vec<bool>>);

    #[async_trait::async_trait]
    impl system::fleet::FleetUpdateHook for RecordingFleet {
        async fn fleet_update(
            &self,
            req: system::fleet::FleetUpdateRequest,
            _ctx: &contract::ToolCtx,
        ) -> Result<system::fleet::FleetUpdateOutput> {
            self.0.lock().unwrap().push(req.execute);
            Ok(system::fleet::FleetUpdateOutput {
                dry_run: !req.execute,
                systems: vec![system::fleet::FleetSystemResult {
                    host: "node-1".to_owned(),
                    current: Some("0.2.28".to_owned()),
                    target: Some("0.2.29".to_owned()),
                    status: system::fleet::UpdateRowStatus::UpdateAvailable,
                    ..Default::default()
                }],
                ..Default::default()
            })
        }
    }

    #[tokio::test]
    async fn a_dry_run_roll_asks_for_no_update_and_answers_a_plan() {
        in_scratch_db(async {
            let fleet = Arc::new(RecordingFleet::default());
            let hook: Arc<dyn system::fleet::FleetUpdateHook + Send + Sync> =
                Arc::<RecordingFleet>::clone(&fleet);
            let mut ctx = serve_ctx();
            ctx.register_service(hook);
            ctx.set_dry_run(true);
            let key = SystemKey {
                id: utils::id::new().parse().unwrap(),
            };
            let Mutation::Applied { value } =
                SystemsRoll::post(key, SystemUpdateArgs::default(), &ctx)
                    .await
                    .unwrap()
            else {
                panic!("the roll reports what it found");
            };
            assert_eq!(*fleet.0.lock().unwrap(), [false]);
            let plan = SystemsRoll::preview(&value).unwrap();
            assert_eq!(plan.changes[0].target, "systems/node-1");
            assert_eq!(plan.changes[0].action, "update");
            assert_eq!(plan.changes[0].detail.as_deref(), Some("0.2.28 → 0.2.29"));
        })
        .await;
    }

    #[tokio::test]
    async fn system_update_dry_run_with_a_version_does_not_apply() {
        in_scratch_db(async {
            let args = SystemUpdateArgs {
                version: Some("0.0.1".to_owned()),
                self_only: true,
                view: Some(UpdateView::Channels),
                ..Default::default()
            };
            let mut ctx = serve_ctx();
            ctx.set_dry_run(true);
            let SystemUpdateResult::Update(out) = system_update(args, &ctx).await.unwrap() else {
                panic!("a single-system dry run returns the update shape");
            };
            assert!(out.applied.is_none(), "dryRun applied {:?}", out.applied);
        })
        .await;
    }

    fn unreachable_dev_source_ctx() -> contract::ToolCtx {
        let ctx = serve_ctx();
        write_dev_source_in(&ctx.config.app_dir, "http://127.0.0.1:1").expect("write dev source");
        ctx
    }

    fn attempted_apply(out: &SystemUpdateOutput) -> bool {
        out.errors
            .iter()
            .any(|e| e.contains("dev-source check failed"))
    }

    #[tokio::test]
    async fn a_direct_update_fires_by_default() {
        in_scratch_db(async {
            let ctx = unreachable_dev_source_ctx();
            let id = "019f0000-0000-7000-8000-0000000000aa";
            std::fs::write(ctx.config.app_dir.join("machine_id"), id).unwrap();
            let args = SystemUpdateArgs {
                id: Some(id.parse().unwrap()),
                view: Some(UpdateView::Channels),
                ..Default::default()
            };
            let SystemUpdateResult::Update(out) = system_update(args, &ctx).await.unwrap() else {
                panic!("a single-system update returns the update shape");
            };
            assert!(
                attempted_apply(&out),
                "a direct call must attempt the apply: {out:?}"
            );
        })
        .await;
    }

    #[test]
    fn a_forwarded_leg_speaks_the_dry_run_protocol() {
        let leg = forwarded_leg(SystemUpdateArgs::default());
        assert!(leg.self_only && leg.dry_run_leg);
    }

    #[tokio::test]
    async fn a_new_controller_leg_applies_unless_dry_run() {
        in_scratch_db(async {
            let ctx = unreachable_dev_source_ctx();
            let leg = SystemUpdateArgs {
                view: Some(UpdateView::Channels),
                ..forwarded_leg(SystemUpdateArgs::default())
            };
            let SystemUpdateResult::Update(out) = system_update(leg, &ctx).await.unwrap() else {
                panic!("a single-system update returns the update shape");
            };
            assert!(attempted_apply(&out), "a new leg must apply: {out:?}");

            let mut dry = unreachable_dev_source_ctx();
            dry.set_dry_run(true);
            let leg = SystemUpdateArgs {
                view: Some(UpdateView::Channels),
                ..forwarded_leg(SystemUpdateArgs::default())
            };
            let SystemUpdateResult::Update(out) = system_update(leg, &dry).await.unwrap() else {
                panic!("a single-system update returns the update shape");
            };
            assert!(
                !attempted_apply(&out) && out.applied.is_none(),
                "a dry-run leg must not apply: {out:?}"
            );
        })
        .await;
    }

    #[test]
    fn an_old_controller_leg_is_refused_before_it_can_apply() {
        for leg in [
            serde_json::json!({ "self_only": true, "execute": true }),
            serde_json::json!({ "self_only": true, "execute": false }),
            serde_json::json!({ "self_only": true, "execute": true, "version": "9.9.9" }),
        ] {
            let err = contract::plan::dry_run_requested(&leg).unwrap_err();
            assert!(
                err.to_string().contains("`execute` was removed"),
                "{leg}: {err}"
            );
        }
    }

    #[tokio::test]
    async fn a_bare_self_only_leg_only_probes() {
        in_scratch_db(async {
            let ctx = unreachable_dev_source_ctx();
            let args = SystemUpdateArgs {
                self_only: true,
                view: Some(UpdateView::Channels),
                ..Default::default()
            };
            let SystemUpdateResult::Update(out) = system_update(args, &ctx).await.unwrap() else {
                panic!("a single-system update returns the update shape");
            };
            assert!(
                !attempted_apply(&out) && out.applied.is_none(),
                "an old controller's probe leg must not apply: {out:?}"
            );
        })
        .await;
    }

    async fn failing_release_api() -> (wiremock::MockServer, String) {
        let server = wiremock::MockServer::start().await;
        wiremock::Mock::given(wiremock::matchers::method("GET"))
            .respond_with(wiremock::ResponseTemplate::new(500))
            .mount(&server)
            .await;
        let api = format!("{}/api/v1/repos/argyle-labs/orca", server.uri());
        (server, api)
    }

    #[tokio::test]
    async fn a_fleet_leg_lists_versions_from_the_systems_own_gitea_source() {
        let (_server, api) = failing_release_api().await;
        let mut ctx = serve_ctx();
        ctx.set_dry_run(true);
        let out = in_scratch_db(async {
            system::release_source::set(vec![system::release_source::ReleaseSource::Gitea(
                api.clone(),
            )])
            .expect("set release source");
            let leg = forwarded_leg(SystemUpdateArgs::default());
            let SystemUpdateResult::Update(out) = system_update(leg, &ctx).await.unwrap() else {
                panic!("a fleet leg returns the update shape");
            };
            out
        })
        .await;
        let listing = out
            .errors
            .iter()
            .find(|e| e.starts_with("list versions failed"))
            .expect("the failing source is reported");
        assert!(listing.contains(&api), "{listing}");
        assert!(
            out.errors.iter().all(|e| !e.contains("api.github.com")),
            "a gitea-sourced system must never list from GitHub: {:?}",
            out.errors
        );
    }

    #[tokio::test]
    async fn setting_the_release_source_never_applies_an_update() {
        let (_server, api) = failing_release_api().await;
        let ctx = unreachable_dev_source_ctx();
        let out = in_scratch_db(async {
            let args = SystemUpdateArgs {
                release_source: Some(api.clone()),
                view: Some(UpdateView::Channels),
                ..Default::default()
            };
            let SystemUpdateResult::Update(out) = system_update(args, &ctx).await.unwrap() else {
                panic!("setting the source returns the update shape");
            };
            assert_eq!(
                system::release_source::configured().unwrap(),
                [system::release_source::ReleaseSource::Gitea(api.clone())]
            );
            out
        })
        .await;
        assert!(
            !attempted_apply(&out) && out.applied.is_none(),
            "setting the release source must not apply: {out:?}"
        );
        assert!(
            out.notes
                .iter()
                .any(|n| n == &format!("release sources set to gitea={api}")),
            "{out:?}"
        );
    }

    async fn relayed_refusal(id: Option<system::system_id::SystemId>) -> anyhow::Error {
        let mut ctx = serve_ctx();
        ctx.register_service(contract::mesh_relay::RelayingPeer("caller".into()));
        let args = SystemUpdateArgs {
            id,
            ..Default::default()
        };
        system_update(args, &ctx).await.expect_err("relayed")
    }

    #[tokio::test]
    async fn a_peer_dispatched_update_is_refused_with_or_without_an_id() {
        in_scratch_db(async {
            for id in [
                None,
                Some("019f0000-0000-7000-8000-0000000000ab".parse().unwrap()),
            ] {
                let err = relayed_refusal(id).await;
                assert_eq!(error_code(&err), Some("args.invalid"), "{err}");
                assert!(
                    err.to_string().ends_with(
                        "system.update is addressed by --id; relayed fleet updates are refused"
                    ),
                    "{err}"
                );
            }
        })
        .await;
    }

    #[tokio::test]
    async fn an_id_addressed_update_of_a_pinned_system_is_refused() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let ctx = contract::ToolCtx::new(Arc::new(contract::config::Config::under(tmp.path())));
        let id: system::system_id::SystemId =
            "019f0000-0000-7000-8000-0000000000ad".parse().unwrap();
        let err = db::with_db_path(tmp.path().join("orca.db"), async {
            seed_local_id(&id.to_string());
            crate::update_pin::set_pin("v1.0.0", Some(&id)).expect("pin set");
            let args = SystemUpdateArgs {
                id: Some(id.clone()),
                ..Default::default()
            };
            system_update(args, &ctx).await.expect_err("refused")
        })
        .await;
        assert_eq!(error_code(&err), Some("args.invalid"), "{err}");
        let msg = err.to_string();
        assert!(
            msg.contains("pinned to v1.0.0") && msg.contains("--version"),
            "{msg}"
        );
    }

    #[tokio::test]
    async fn an_explicit_version_never_persists_a_pin() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let ctx = contract::ToolCtx::new(Arc::new(contract::config::Config::under(tmp.path())));
        std::fs::write(tmp.path().join("machine_id"), utils::id::new()).expect("seed machine_id");
        system::host_identity::init(tmp.path()).expect("init identity");
        let pins = db::with_db_path(tmp.path().join("orca.db"), async {
            let args = SystemUpdateArgs {
                version: Some(utils::build_info::version().to_owned()),
                view: Some(UpdateView::Channels),
                ..forwarded_leg(SystemUpdateArgs::default())
            };
            let SystemUpdateResult::Update(out) = system_update(args, &ctx).await.unwrap() else {
                panic!("a version leg returns the update shape");
            };
            assert!(out.pinned_to.is_none(), "{out:?}");
            crate::update_pin::pin_for(system::host_identity::machine_id()).expect("pin lookup")
        })
        .await;
        assert!(pins.is_none());
        assert!(!system::update_state::pin_path_in(tmp.path()).exists());
    }

    fn seed_local_id(id: &str) {
        settings::set(db::config_store::LOCAL_SYSTEM_ID_SETTING, id).expect("seed local id");
    }

    #[tokio::test]
    async fn a_self_leg_without_a_version_refuses_its_own_pin() {
        let ctx = serve_ctx();
        let id = std::fs::read_to_string(ctx.config.app_dir.join("machine_id")).unwrap();
        let err = in_scratch_db(async {
            seed_local_id(&id);
            crate::update_pin::set_pin("1.0.0", None).expect("pin set");
            let leg = forwarded_leg(SystemUpdateArgs::default());
            system_update(leg, &ctx).await.expect_err("refused")
        })
        .await;
        assert!(err.to_string().contains("pinned to v1.0.0"), "{err}");
    }

    #[tokio::test]
    async fn a_missing_local_id_fails_rather_than_reading_as_unpinned() {
        let ctx = contract::ToolCtx::new(Arc::new(contract::config::Config::isolated()));
        let err = in_scratch_db(async {
            let leg = forwarded_leg(SystemUpdateArgs::default());
            system_update(leg, &ctx).await.expect_err("no id")
        })
        .await;
        assert!(err.to_string().contains("this system has no id"), "{err}");
    }

    fn error_code(err: &anyhow::Error) -> Option<&str> {
        err.downcast_ref::<contract::OrcaError>()
            .and_then(|e| e.code.as_deref())
    }

    #[tokio::test]
    async fn a_release_source_with_a_version_is_refused() {
        in_scratch_db(async {
            let args = SystemUpdateArgs {
                release_source: Some("gitea".to_owned()),
                version: Some("v1.2.3".to_owned()),
                ..Default::default()
            };
            let Err(err) = system_update(args, &serve_ctx()).await else {
                panic!("release_source with version must be refused");
            };
            assert_eq!(error_code(&err), Some("args.invalid"), "{err}");
        })
        .await;
    }

    #[tokio::test]
    async fn system_update_dry_run_refuses_a_mutation_it_cannot_preview() {
        in_scratch_db(async {
            let args = SystemUpdateArgs {
                hostname: Some("renamed".to_owned()),
                self_only: true,
                ..Default::default()
            };
            let mut ctx = serve_ctx();
            ctx.set_dry_run(true);
            let Err(err) = system_update(args, &ctx).await else {
                panic!("dryRun must not apply a hostname change");
            };
            assert!(
                err.to_string().contains("cannot preview `hostname`"),
                "{err}"
            );
        })
        .await;
    }

    #[tokio::test]
    async fn system_update_disable_cap_requires_name() {
        in_scratch_db(async {
            let args = SystemUpdateArgs {
                action: Some(SystemUpdateAction::DisableCap),
                reason: Some("maint".to_owned()),
                ..Default::default()
            };
            let ctx = serve_ctx();
            let Err(err) = system_update(args, &ctx).await else {
                panic!("disable_cap without a name must error");
            };
            assert!(err.to_string().contains("`name` is required"), "{err}");
        })
        .await;
    }

    #[tokio::test]
    async fn system_update_disable_cap_requires_reason() {
        in_scratch_db(async {
            let args = SystemUpdateArgs {
                action: Some(SystemUpdateAction::DisableCap),
                name: Some("docker".to_owned()),
                ..Default::default()
            };
            let ctx = serve_ctx();
            let Err(err) = system_update(args, &ctx).await else {
                panic!("disable_cap without a reason must error");
            };
            assert!(err.to_string().contains("`reason` is required"), "{err}");
        })
        .await;
    }

    #[tokio::test]
    async fn system_update_disable_cap_rejects_unknown_provider() {
        in_scratch_db(async {
            let args = SystemUpdateArgs {
                action: Some(SystemUpdateAction::DisableCap),
                name: Some("not-a-real-provider".to_owned()),
                reason: Some("maint".to_owned()),
                ..Default::default()
            };
            let ctx = serve_ctx();
            let Err(err) = system_update(args, &ctx).await else {
                panic!("unknown provider must error before any db write");
            };
            assert!(err.to_string().contains("unknown capability"), "{err}");
        })
        .await;
    }

    #[tokio::test]
    async fn system_update_enable_cap_rejects_unknown_provider() {
        in_scratch_db(async {
            let args = SystemUpdateArgs {
                action: Some(SystemUpdateAction::EnableCap),
                name: Some("not-a-real-provider".to_owned()),
                ..Default::default()
            };
            let ctx = serve_ctx();
            let Err(err) = system_update(args, &ctx).await else {
                panic!("enable_cap on unknown provider must error");
            };
            assert!(err.to_string().contains("unknown capability"), "{err}");
        })
        .await;
    }

    #[tokio::test]
    async fn system_update_recheck_cap_requires_name() {
        in_scratch_db(async {
            let args = SystemUpdateArgs {
                action: Some(SystemUpdateAction::RecheckCap),
                name: Some("   ".to_owned()),
                ..Default::default()
            };
            let ctx = serve_ctx();
            let Err(err) = system_update(args, &ctx).await else {
                panic!("blank name must error");
            };
            assert!(err.to_string().contains("`name` is required"), "{err}");
        })
        .await;
    }

    #[tokio::test]
    async fn system_update_recheck_cap_rejects_unknown_provider() {
        in_scratch_db(async {
            let args = SystemUpdateArgs {
                action: Some(SystemUpdateAction::RecheckCap),
                name: Some("not-a-real-provider".to_owned()),
                ..Default::default()
            };
            let ctx = serve_ctx();
            let Err(err) = system_update(args, &ctx).await else {
                panic!("recheck_cap on unknown provider must error");
            };
            assert!(err.to_string().contains("unknown capability"), "{err}");
        })
        .await;
    }

    #[tokio::test]
    async fn delegate_fetch_and_apply_errors_when_no_remote_exec_transport() {
        let ctx = serve_ctx();
        let dbp = scratch_db_path("secure-no-transport");
        let peer_id = utils::id::new();
        let err = db::with_db_path(dbp, async {
            db::pool::Db::process()
                .write(|conn| {
                    db::mesh::peerdb::upsert_peer(
                        conn,
                        db::mesh::peerdb::PeerEndpoint {
                            peer_id: &peer_id,
                            hostname: "delta-host",
                            addr: "10.0.0.9",
                            port: 8099,
                        },
                        None,
                        "",
                    )
                })
                .expect("insert peer");
            delegate_fetch_and_apply(
                Delegated {
                    version: Some("0.0.9"),
                    pinned: &[],
                },
                &Channel::Stable,
                &ctx,
            )
            .await
        })
        .await
        .expect_err("no RemoteExec transport must bail even with a paired member");
        let msg = err.to_string();
        assert!(msg.contains("no RemoteExec transport"), "{msg}");
    }

    #[test]
    fn pending_restart_defaults_and_roundtrips() {
        let pr = PendingRestart {
            target: "0.0.7".to_owned(),
            age_secs: 42,
        };
        let json = serde_json::to_string(&pr).unwrap();
        let back: PendingRestart = serde_json::from_str(&json).unwrap();
        assert_eq!(back.target, "0.0.7");
        assert_eq!(back.age_secs, 42);
        let empty: PendingRestart = serde_json::from_str("{}").unwrap();
        assert!(empty.target.is_empty());
        assert_eq!(empty.age_secs, 0);
    }

    #[test]
    fn system_update_args_are_sent_snake_case_and_accepted_either_way() {
        let a: SystemUpdateArgs = serde_json::from_str(
            r#"{"self_only":true,"id":"019f0000-0000-7000-8000-000000000000"}"#,
        )
        .unwrap();
        assert!(a.self_only);
        assert_eq!(
            a.id.as_deref(),
            Some("019f0000-0000-7000-8000-000000000000")
        );
        let camel: SystemUpdateArgs =
            serde_json::from_str(r#"{"selfOnly":true,"releaseSource":"gitea"}"#).unwrap();
        assert!(camel.self_only);
        assert_eq!(camel.release_source.as_deref(), Some("gitea"));
        let sent = serde_json::to_value(SystemUpdateArgs {
            self_only: true,
            release_source: Some("gitea".into()),
            ..Default::default()
        })
        .unwrap();
        assert_eq!(sent["self_only"], serde_json::json!(true), "{sent}");
        assert_eq!(sent["release_source"], serde_json::json!("gitea"), "{sent}");
        assert!(
            serde_json::from_str::<SystemUpdateArgs>(r#"{"self_only":true,"selfOnly":true}"#)
                .is_err()
        );
    }

    #[test]
    fn fetch_release_asset_output_is_sent_snake_case() {
        let out = FetchReleaseAssetOutput {
            asset_b64: "AA==".into(),
            sha256: "x".into(),
            version: "1".into(),
        };
        let v = serde_json::to_value(&out).unwrap();
        assert_eq!(v["asset_b64"], serde_json::json!("AA=="), "{v}");
        let camel: FetchReleaseAssetOutput =
            serde_json::from_str(r#"{"assetB64":"AA==","sha256":"x","version":"1"}"#).unwrap();
        assert_eq!(camel.asset_b64, "AA==");
    }

    #[test]
    fn camel_case_update_output_still_decodes() {
        let out: SystemUpdateOutput = serde_json::from_str(
            r#"{"currentVersion":"0.0.9","updateAvailable":true,"pendingRestart":{"target":"t","ageSecs":3}}"#,
        )
        .unwrap();
        assert_eq!(out.current_version, "0.0.9");
        assert_eq!(out.update_available, Some(true));
        assert_eq!(out.pending_restart.unwrap().age_secs, 3);
    }

    #[test]
    fn snake_case_args_from_an_older_caller_still_bind() {
        let a: SystemUpdateArgs = serde_json::from_str(
            r#"{"host_actions":["os_packages"],"versions_page":2,"lan_v4":"10.0.0.5","dev_source":"http://x/"}"#,
        )
        .unwrap();
        assert_eq!(a.host_actions, [HostAction::OsPackages]);
        assert_eq!(a.versions_page, Some(2));
        assert_eq!(a.lan_v4.as_deref(), Some("10.0.0.5"));
        assert_eq!(a.dev_source.as_deref(), Some("http://x/"));
    }

    #[test]
    fn snake_case_update_output_from_an_older_peer_still_decodes() {
        let out: SystemUpdateOutput = serde_json::from_str(
            r#"{"current_version":"0.0.9","channel":"beta","update_available":true}"#,
        )
        .unwrap();
        assert_eq!(out.current_version, "0.0.9");
        assert_eq!(out.update_available, Some(true));
    }

    #[test]
    fn omitting_the_id_addresses_every_system() {
        let from_empty: SystemUpdateArgs = serde_json::from_str("{}").unwrap();
        assert_eq!(from_empty.id, None);
        assert!(!from_empty.self_only);
        assert!(!SystemUpdateArgs::default().self_only);
    }

    #[tokio::test]
    async fn a_bare_call_takes_the_fleet_path_not_this_host_only() {
        let ctx = contract::ToolCtx::new(Arc::new(contract::config::Config::sandboxed()));
        let err = system_update(SystemUpdateArgs::default(), &ctx)
            .await
            .map(|_| ())
            .expect_err("a bare update addresses every system and needs the hook");
        let msg = err.to_string();
        assert!(msg.contains("no fleet-update hook registered"), "{msg}");
        assert!(msg.contains("--id <system>"), "{msg}");
    }

    #[tokio::test]
    async fn a_stale_scope_key_is_rejected_rather_than_silently_widened() {
        let ctx = contract::ToolCtx::new(Arc::new(contract::config::Config::sandboxed()));
        let args: SystemUpdateArgs = serde_json::from_str(r#"{"scope":"host"}"#).unwrap();
        assert_eq!(args.scope.as_deref(), Some("host"));
        let err = system_update(args, &ctx)
            .await
            .map(|_| ())
            .expect_err("a stale scope key must be rejected");
        let msg = err.to_string();
        assert!(msg.contains("`scope` is gone"), "{msg}");
        assert!(msg.contains("--id"), "{msg}");
    }

    #[test]
    fn this_system_args_are_recognised_by_name() {
        for (args, want) in [
            (
                SystemUpdateArgs {
                    hostname: Some("node-14".into()),
                    ..Default::default()
                },
                Some("hostname"),
            ),
            (
                SystemUpdateArgs {
                    daemon: Some("stop".into()),
                    ..Default::default()
                },
                Some("daemon"),
            ),
            (
                SystemUpdateArgs {
                    channel: Some("beta".into()),
                    ..Default::default()
                },
                Some("channel"),
            ),
            (
                SystemUpdateArgs {
                    host_actions: vec![HostAction::RefreshHost],
                    ..Default::default()
                },
                Some("refresh_host"),
            ),
            (
                SystemUpdateArgs {
                    fqdn: Some("node-14.lan".into()),
                    ..Default::default()
                },
                Some("fqdn"),
            ),
        ] {
            assert_eq!(fleet_incompatible_arg(&args), want);
        }

        let args = SystemUpdateArgs {
            dry_run_leg: true,
            fleet_options: vec![FleetOption::Prerelease],
            host_actions: vec![HostAction::OsPackages],
            ..Default::default()
        };
        assert_eq!(fleet_incompatible_arg(&args), None);
    }
}
