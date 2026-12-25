//! Generic service tool surface.
//!
//! orca does not mint a tool namespace per service. These few verbs take the
//! service *name* as a parameter and iterate the process-global `service`
//! registry ([`plugin_toolkit::service`]) that each backend plugin registers
//! itself against at load:
//!
//! * `service.list`      — every registered service backend + its capabilities
//! * `service.deploy`    — build the backend's `WorkloadSpec` and place it on a
//!   matching deploy target (composition, not duplication)
//! * `service.backup`    — snapshot a service instance's config/data
//! * `service.restore`   — restore from a backup artifact
//! * `service.configure` — apply service-specific config
//! * `service.status`    — health/diagnostics
//!
//! `service.deploy` is the composition seam: a service describes *what* to run
//! (its `WorkloadSpec`); `deploy_target` owns *where/how* to run it. The service
//! domain never drives `pct`/`docker` itself.
//!
//! Dispatched through the single daemon handler so CLI / REST / MCP / UI share
//! one path ([[feedback-cli-api-mcp-one-path]]).

use derive_tool::orca_tool;
use plugin_toolkit::deploy_target::{
    self, DeployCapability, DeployOutcome, DeployTarget, Runtime, TargetKind,
};
use plugin_toolkit::service::{
    self, BackupArtifact, Route, Routes, ServiceProvider, ServiceStatus, parse_runtime,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::sync::Arc;

// ── list ─────────────────────────────────────────────────────────────

#[derive::orca_struct(args)]
#[serde(rename_all = "camelCase", default)]
#[derive(Debug)]
pub struct ServiceListArgs {
    #[arg(long)]
    #[orca(description = "Max items to return this page (clamped to [1, 200]; default 50).")]
    pub limit: Option<u32>,
    #[arg(long)]
    #[orca(
        description = "Opaque cursor from a previous page's `nextCursor`. Omit for the first page."
    )]
    pub cursor: Option<String>,
}

#[derive(Serialize, Deserialize, JsonSchema, Debug)]
#[serde(rename_all = "camelCase")]
pub struct ServiceListOutput {
    pub providers: Vec<ServiceProvider>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(description = "Opaque cursor for the next page, or absent on the last page.")]
    pub next_cursor: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(description = "Total providers across all pages.")]
    pub total: Option<u64>,
}

#[orca_tool(
    id = "5c1cc694-bf9a-738a-9187-4fe603f458c1",
    domain = "service",
    verb = "list",
    description = "Every service backend registered with this daemon, with the runtimes and lifecycle capabilities each advertises. Empty before any service plugin loads."
)]
fn service_list(args: ServiceListArgs, _ctx: &contract::ToolCtx) -> ServiceListOutput {
    let mut providers = service::providers();
    providers.sort_by(|a, b| a.name.cmp(&b.name));
    let params = contract::paging::PageParams {
        limit: args.limit,
        cursor: args.cursor,
    };
    let page = contract::paging::Page::from_slice(providers, &params);
    ServiceListOutput {
        providers: page.items,
        next_cursor: page.next_cursor,
        total: page.total,
    }
}

// ── shared endpoint args ─────────────────────────────────────────────
// The instance an op targets, carried inline on every call. There is NO verb
// that registers an instance, so these cannot yet be stored and the creds are
// repeated per call. Naming an unbuilt verb here as though it existed is how
// `service.connect` ended up in shipped operator-facing error text (#615).

#[derive::orca_struct(args)]
#[derive(Clone)]
#[serde(rename_all = "camelCase", default)]
pub struct EndpointArgs {
    #[arg(long)]
    #[orca(description = "Service provider name, e.g. `audiobookshelf`.")]
    pub service: String,
    #[arg(long)]
    #[orca(description = "Instance name, unique within the provider.")]
    pub instance: String,
    #[arg(long = "route")]
    #[orca(
        description = "Reachability routes, repeatable, each `kind:scheme://host[:port]` — e.g. `lan_v4:http://10.0.0.5:8990`, `fqdn:https://sonarr.example.com`, `tailscale_v4:http://100.64.0.5:8990`, `wireguard_v4:http://10.0.0.5:8990`. `kind` is any label (nothing whitelists kinds); the `lan_v4` route's port is the host bind for `workload_spec`, the rest are reach paths. Order is priority (index 0 = primary)."
    )]
    pub routes: Vec<String>,
    #[arg(long, default_value = "")]
    #[orca(description = "Deploy-target host the instance runs on.")]
    pub host: String,
    #[arg(long)]
    #[orca(
        description = "Runtime the instance runs as (`docker`/`podman`/`lxc`/`vm`). Drives the backup path; absent = the backend's first declared runtime."
    )]
    pub runtime: Option<String>,
    #[arg(long)]
    #[orca(
        description = "Backup method override (`tar`/`pbs`/…). Absent = auto-select (a Proxmox LXC/VM with PBS available routes to `pbs`, else `tar`)."
    )]
    pub method: Option<String>,
    #[arg(long, default_value = "")]
    #[orca(description = "API token / credential.")]
    pub token: String,
}

impl std::fmt::Debug for EndpointArgs {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EndpointArgs")
            .field("service", &self.service)
            .field("instance", &self.instance)
            .field("routes", &self.routes)
            .field("host", &self.host)
            .field("runtime", &self.runtime)
            .field("method", &self.method)
            .field("token", &"<redacted>")
            .finish()
    }
}

impl EndpointArgs {
    /// Where this instance is reachable. Addressing is the ordered route set and
    /// nothing else — there is no descriptor object wrapping it (#615).
    fn reach(&self) -> anyhow::Result<Routes> {
        build_routes(&self.routes)
    }

    /// The runtime this instance runs as, when the caller named one.
    fn runtime(&self) -> Option<Runtime> {
        self.runtime.as_deref().and_then(|s| parse_runtime(s).ok())
    }
}

/// Build the first-class [`Routes`] set from repeated `--route kind:url` args.
/// Priority is arg order (index 0 = primary). Nothing whitelists `kind`.
fn build_routes(routes: &[String]) -> anyhow::Result<Routes> {
    routes.iter().map(|s| parse_route_arg(s)).collect()
}

/// Parse a `--route` arg `kind:scheme://host[:port]` into a [`Route`].
fn parse_route_arg(spec: &str) -> anyhow::Result<Route> {
    let (kind, url) = spec
        .split_once(':')
        .ok_or_else(|| anyhow::anyhow!("route `{spec}`: expected `kind:scheme://host[:port]`"))?;
    parse_url_route(kind, url)
}

/// Parse `scheme://host[:port][/path]` under a given `kind` into a [`Route`],
/// dropping any path/query. Bracketed IPv6 authorities are handled.
fn parse_url_route(kind: &str, url: &str) -> anyhow::Result<Route> {
    let (scheme, rest) = url
        .split_once("://")
        .ok_or_else(|| anyhow::anyhow!("route `{url}`: missing `scheme://`"))?;
    let authority = rest.split(['/', '?']).next().unwrap_or(rest);
    let (host, port) = split_host_port(authority)?;
    if host.is_empty() {
        anyhow::bail!("route `{url}`: empty host");
    }
    Ok(Route::new(kind, scheme, host, port))
}

/// Split a URL authority into `(host, port)`. IPv6 literals must be bracketed
/// (`[fd00::1]:80`); a trailing `:NNNN` that does not parse as a port is treated
/// as part of a bare host rather than a port.
fn split_host_port(authority: &str) -> anyhow::Result<(String, Option<u16>)> {
    if let Some(rest) = authority.strip_prefix('[') {
        let (host, tail) = rest
            .split_once(']')
            .ok_or_else(|| anyhow::anyhow!("route `{authority}`: unclosed IPv6 bracket"))?;
        let port = match tail.strip_prefix(':') {
            Some(p) => Some(
                p.parse::<u16>()
                    .map_err(|_| anyhow::anyhow!("route `{authority}`: invalid port `{p}`"))?,
            ),
            None => None,
        };
        return Ok((host.to_owned(), port));
    }
    Ok(authority
        .rsplit_once(':')
        .and_then(|(h, p)| p.parse::<u16>().ok().map(|port| (h.to_owned(), Some(port))))
        .unwrap_or_else(|| (authority.to_owned(), None)))
}

fn backend_for(name: &str) -> anyhow::Result<Arc<dyn service::ServiceBackend>> {
    service::backend(name).ok_or_else(|| anyhow::anyhow!("no service backend named `{name}`"))
}

// ── create{action=deploy|backup} ─────────────────────────────────────

#[derive::orca_struct(args)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
#[orca(description = "The `service.create` action.")]
pub enum ServiceCreateAction {
    #[orca(description = "Build the backend's `WorkloadSpec` and place it on a deploy target.")]
    Deploy,
    #[orca(description = "Snapshot a service instance's config/data into a restorable artifact.")]
    Backup,
}

#[derive::orca_struct(args)]
#[serde(rename_all = "camelCase", default)]
#[derive(Debug)]
pub struct ServiceCreateArgs {
    #[arg(long, value_enum)]
    #[orca(description = "Which create action to run: `deploy` or `backup`.")]
    pub action: Option<ServiceCreateAction>,
    #[command(flatten)]
    pub endpoint: EndpointArgs,
    #[arg(long)]
    #[orca(
        description = "`deploy`: UUID of the deploy target to launch on (see `deploy.list`). Absent = the single target matching `--host` + `--runtime`."
    )]
    pub target_id: Option<utils::id::Id>,
    #[arg(long)]
    #[orca(
        description = "`deploy`: also publish every port on `127.0.0.1`, for same-host clients such as a reverse proxy whose upstream is loopback."
    )]
    pub loopback_publish: bool,
}

/// A mesh member as `--host` may name it.
struct MemberNames {
    host: String,
    aliases: Vec<String>,
    is_local: bool,
}

/// The autodetected interface addresses the mesh cache holds for the member
/// `host` names, or `None` when no member answers to it.
fn host_addresses(host: &str) -> anyhow::Result<Option<Routes>> {
    let members = mesh::fleet_targets::fleet_targets()?;
    db::pool::with_pooled_or_open(|conn| {
        let mut names = Vec::with_capacity(members.len());
        let mut routes = Vec::with_capacity(members.len());
        for member in &members {
            let rows: Routes = if member.is_local {
                db::host_addressing::list_host_addressing(conn)?
                    .iter()
                    .map(Route::from)
                    .collect()
            } else {
                db::host_addressing::list_peer_addresses(conn, &member.peer_id)?
            };
            names.push(MemberNames {
                host: member.host.clone(),
                aliases: rows
                    .iter()
                    .filter(|r| r.kind == "fqdn" || r.kind == "display_name")
                    .map(|r| r.value.clone())
                    .collect(),
                is_local: member.is_local,
            });
            routes.push(rows);
        }
        Ok(resolve_member(host, &names)?
            .and_then(|i| routes.get(i))
            .map(db::host_addressing::autodetected))
    })
}

type MemberMatcher<'a> = dyn Fn(&MemberNames) -> bool + 'a;

fn resolve_member(host: &str, members: &[MemberNames]) -> anyhow::Result<Option<usize>> {
    let wanted = deploy_target::normalize_host(host);
    let local_spelling = matches!(
        wanted.as_str(),
        "" | "local" | "localhost" | "127.0.0.1" | "::1"
    );
    let exact = |m: &MemberNames| {
        (m.is_local && local_spelling) || deploy_target::normalize_host(&m.host) == wanted
    };
    let short = |name: &str| {
        let name = deploy_target::normalize_host(name);
        match name.parse::<std::net::IpAddr>() {
            Ok(_) => name,
            Err(_) => name.split('.').next().unwrap_or_default().to_owned(),
        }
    };
    let loose = |m: &MemberNames| {
        std::iter::once(&m.host)
            .chain(&m.aliases)
            .any(|name| !name.trim().is_empty() && short(name) == short(&wanted))
    };
    let matchers: [&MemberMatcher<'_>; 2] = [&exact, &loose];
    for matches in matchers {
        let found: Vec<usize> = members
            .iter()
            .enumerate()
            .filter(|(_, m)| matches(m))
            .map(|(i, _)| i)
            .collect();
        match found.as_slice() {
            [] => {}
            [only] => return Ok(Some(*only)),
            _ => anyhow::bail!("host `{host}` names more than one mesh member; use its exact name"),
        }
    }
    Ok(None)
}

fn same_host(a: &str, b: &str) -> bool {
    deploy_target::normalize_host(a) == deploy_target::normalize_host(b)
}

/// `detail` with `warning` appended.
fn with_warning(detail: Option<String>, warning: &str) -> String {
    detail.filter(|d| !d.trim().is_empty()).map_or_else(
        || format!("warning: {warning}"),
        |d| format!("{d}; warning: {warning}"),
    )
}

fn select_deploy_target(
    candidates: Vec<(utils::id::Id, Arc<dyn DeployTarget>)>,
    target_id: Option<&str>,
    host: &str,
    runtime: Runtime,
) -> anyhow::Result<Arc<dyn DeployTarget>> {
    if let Some(raw) = target_id {
        if raw.trim().is_empty() {
            anyhow::bail!("`targetId` must not be blank");
        }
        let uuid = raw
            .parse::<utils::id::Id>()
            .map_err(|e| anyhow::anyhow!("`targetId`: {e}"))?;
        let target = candidates
            .into_iter()
            .find(|(u, _)| *u == uuid)
            .map(|(_, t)| t)
            .ok_or_else(|| anyhow::anyhow!("no deploy target with id `{uuid}`"))?;
        if !host.trim().is_empty() && !same_host(host, target.host()) {
            anyhow::bail!(
                "deploy target `{uuid}` is on host `{}`, not `{host}`",
                target.host()
            );
        }
        if target.runtime() != runtime || !target.supports(DeployCapability::Launch) {
            anyhow::bail!(
                "deploy target `{uuid}` ({}) cannot launch runtime `{}`",
                target.id().describe(),
                runtime.as_str()
            );
        }
        return Ok(target);
    }
    let mut matches: Vec<_> = candidates
        .into_iter()
        .filter(|(_, t)| {
            same_host(t.host(), host)
                && t.runtime() == runtime
                && t.supports(DeployCapability::Launch)
        })
        .collect();
    match matches.len() {
        0 => anyhow::bail!(
            "no deploy target on host `{host}` with runtime `{}` that can launch",
            runtime.as_str()
        ),
        1 => Ok(matches.remove(0).1),
        _ => {
            let ids: Vec<String> = matches.iter().map(|(u, _)| u.to_string()).collect();
            anyhow::bail!(
                "several deploy targets on host `{host}` with runtime `{}` can launch; pass `targetId`, one of: {}",
                runtime.as_str(),
                ids.join(", ")
            )
        }
    }
}

#[derive(Serialize, Deserialize, JsonSchema, Debug)]
#[serde(rename_all = "camelCase")]
pub struct BackupOutput {
    pub artifact: BackupArtifact,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(untagged)]
#[schemars(description = "Untagged so each variant serializes as its bare payload.")]
pub enum ServiceCreateOutput {
    Deploy(DeployOutcome),
    Backup(BackupOutput),
}

#[orca_tool(
    id = "da671f4d-9949-7bba-aa51-cbfaa837777d",
    domain = "service",
    verb = "create",
    tool_callable = true,
    description = "Create a service artifact. `action=deploy` builds the backend's `WorkloadSpec` and places it on a matching deploy target — the service backend describes *what* to run; the deploy target runs it (composition, not duplication). `action=backup` snapshots a service instance's config/data, delegating to the backend's own backup engine (no duplicate logic here)."
)]
async fn service_create(
    args: ServiceCreateArgs,
    _ctx: &contract::ToolCtx,
) -> anyhow::Result<ServiceCreateOutput> {
    let action = args.action.ok_or_else(|| {
        anyhow::anyhow!("`action` is required for service.create (deploy|backup)")
    })?;
    let target = args.endpoint.service.clone();
    utils::invocation_scope::targeting("service", &target, async move {
        let backend = backend_for(&args.endpoint.service)?;
        match action {
            ServiceCreateAction::Deploy => {
                let ep = &args.endpoint;
                let runtime_str = ep
                    .runtime
                    .clone()
                    .ok_or_else(|| anyhow::anyhow!("--runtime is required for action=deploy"))?;
                let runtime = parse_runtime(&runtime_str)?;
                let reach = ep.reach()?;
                let mut spec = backend.workload_spec(runtime, &ep.instance, &reach).await?;
                spec.loopback_publish |= args.loopback_publish;

                let target = select_deploy_target(
                    deploy_target::entries(),
                    args.target_id.as_ref().map(utils::id::Id::as_str),
                    &ep.host,
                    runtime,
                )?;
                let unverified = match host_addresses(target.host())? {
                    None => anyhow::bail!(
                        "deploy target host `{}` matches no mesh member, so its addresses \
                         cannot be checked",
                        target.host()
                    ),
                    Some(own) if own.is_empty() => {
                        spec.ports = reach.bind_publishes_unverified(&spec.ports)?;
                        Some(format!(
                            "the mesh address cache holds no addresses for `{}`; the LAN route \
                             address was bound unverified (run `host.refresh` on it)",
                            target.host()
                        ))
                    }
                    Some(own) => {
                        spec.ports = reach.bind_publishes(&spec.ports, &own)?;
                        None
                    }
                };
                if spec.loopback_publish {
                    let twins = utils::publish::loopback_twins(&spec.ports)?;
                    spec.ports.extend(twins);
                }
                spec.validate_for_target(&target.data_roots())?;
                let key = deploy_target::target_key(&target.id());
                let mut launched =
                    utils::invocation_scope::targeting("deploy_target", &key, target.launch(&spec))
                        .await?;
                if let Some(warning) = unverified {
                    tracing::warn!(host = target.host(), "{warning}");
                    launched.detail = Some(with_warning(launched.detail.take(), &warning));
                }
                Ok(ServiceCreateOutput::Deploy(launched))
            }
            ServiceCreateAction::Backup => Ok(ServiceCreateOutput::Backup(BackupOutput {
                artifact: backend
                    .backup(
                        &args.endpoint.instance,
                        args.endpoint.runtime(),
                        args.endpoint.method.as_deref(),
                    )
                    .await?,
            })),
        }
    })
    .await
}

// ── deploy.list ──────────────────────────────────────────────────────

#[derive::orca_struct(args)]
#[serde(rename_all = "camelCase", default)]
#[derive(Clone, Copy, Debug)]
pub struct DeployListArgs {}

#[derive(Serialize, Deserialize, JsonSchema, Debug)]
#[serde(rename_all = "camelCase")]
pub struct DeployTargetRow {
    pub id: utils::id::Id,
    pub host: String,
    pub runtime: Runtime,
    pub kind: TargetKind,
    pub endpoint: String,
    pub capabilities: Vec<DeployCapability>,
    pub data_roots: Vec<String>,
}

#[derive(Serialize, Deserialize, JsonSchema, Debug)]
#[serde(rename_all = "camelCase")]
pub struct DeployListOutput {
    pub targets: Vec<DeployTargetRow>,
}

#[orca_tool(
    id = "3fcae783-38ba-7838-bdf6-1d69632d00c9",
    domain = "deploy",
    verb = "list",
    role = "read",
    tool_callable = true,
    remote_admin = true,
    description = "Every registered deploy target, addressed by its stable UUID."
)]
fn deploy_list(_args: DeployListArgs, _ctx: &contract::ToolCtx) -> DeployListOutput {
    let mut targets: Vec<DeployTargetRow> = deploy_target::descriptors()
        .into_iter()
        .map(|t| DeployTargetRow {
            id: t.uuid,
            host: t.id.host,
            runtime: t.id.runtime,
            kind: t.id.kind,
            endpoint: utils::http::redact_url(&t.endpoint),
            capabilities: t.capabilities,
            data_roots: t.data_roots,
        })
        .collect();
    targets.sort_by(|a, b| a.host.cmp(&b.host).then(a.id.cmp(&b.id)));
    DeployListOutput { targets }
}

// ── update{action=configure|restore} ─────────────────────────────────

#[derive::orca_struct(args)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
#[orca(description = "The `service.update` action.")]
pub enum ServiceUpdateAction {
    #[orca(description = "Apply service-specific configuration to an instance idempotently.")]
    Configure,
    #[orca(description = "Restore a service instance from a backup artifact path.")]
    Restore,
}

#[derive::orca_struct(args)]
#[serde(rename_all = "camelCase", default)]
#[derive(Debug)]
pub struct ServiceUpdateArgs {
    #[arg(long, value_enum)]
    #[orca(description = "Which update action to run: `configure` or `restore`.")]
    pub action: Option<ServiceUpdateAction>,
    #[command(flatten)]
    pub endpoint: EndpointArgs,
    #[arg(long, default_value = "{}")]
    #[serde(default)]
    #[orca(
        description = "`configure`: service-specific configuration payload (JSON the backend interprets). Defaults to `{}`."
    )]
    pub config: String,
    #[arg(long)]
    #[orca(description = "`restore`: path of the backup artifact to restore from.")]
    pub from: Option<String>,
}

#[derive(Clone, Copy, Serialize, Deserialize, JsonSchema, Debug)]
#[serde(rename_all = "camelCase")]
pub struct OkOutput {
    pub ok: bool,
}

#[orca_tool(
    id = "9216d9be-0c8a-7b67-93b0-d440f3cd07d4",
    domain = "service",
    verb = "update",
    description = "Update a running service instance. `action=configure` applies a service-specific config payload idempotently; `action=restore` restores the instance from a backup artifact path (`--from`)."
)]
async fn service_update(
    args: ServiceUpdateArgs,
    _ctx: &contract::ToolCtx,
) -> anyhow::Result<OkOutput> {
    let action = args.action.ok_or_else(|| {
        anyhow::anyhow!("`action` is required for service.update (configure|restore)")
    })?;
    let target = args.endpoint.service.clone();
    utils::invocation_scope::targeting("service", &target, async move {
        let backend = backend_for(&args.endpoint.service)?;
        match action {
            ServiceUpdateAction::Configure => {
                backend
                    .configure(
                        &args.endpoint.instance,
                        &args.endpoint.reach()?,
                        &args.config,
                    )
                    .await?;
            }
            ServiceUpdateAction::Restore => {
                let from = args
                    .from
                    .as_deref()
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| anyhow::anyhow!("`from` is required for action=restore"))?;
                let artifact = BackupArtifact {
                    service: args.endpoint.service.clone(),
                    instance: args.endpoint.instance.clone(),
                    path: from.to_owned(),
                    ..Default::default()
                };
                backend
                    .restore(
                        &args.endpoint.instance,
                        args.endpoint.runtime(),
                        args.endpoint.method.as_deref(),
                        &artifact,
                    )
                    .await?;
            }
        }
        Ok(OkOutput { ok: true })
    })
    .await
}

// ── detail{view=status} ──────────────────────────────────────────────

#[derive::orca_struct(args)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[serde(rename_all = "camelCase")]
#[orca(
    description = "Which facet `service.detail` reports. `status` (health/diagnostics) is the first; more views fold in here as the enum grows."
)]
pub enum ServiceDetailView {
    #[default]
    Status,
}

#[derive::orca_struct(args)]
#[serde(rename_all = "camelCase", default)]
#[derive(Debug)]
pub struct ServiceDetailArgs {
    #[arg(long, value_enum, default_value = "status")]
    #[serde(default)]
    #[orca(description = "Which facet to report. Defaults to `status`.")]
    pub view: ServiceDetailView,
    #[command(flatten)]
    pub endpoint: EndpointArgs,
}

#[orca_tool(
    id = "4f81a65e-323f-78bf-9baa-b6b10ab51174",
    domain = "service",
    verb = "detail",
    tool_callable = true,
    description = "Detail for a service instance. `view=status` returns health/diagnostics."
)]
async fn service_detail(
    args: ServiceDetailArgs,
    _ctx: &contract::ToolCtx,
) -> anyhow::Result<ServiceStatus> {
    let ServiceDetailView::Status = args.view;
    let target = args.endpoint.service.clone();
    utils::invocation_scope::targeting("service", &target, async move {
        let backend = backend_for(&args.endpoint.service)?;
        Ok(backend
            .status(&args.endpoint.instance, &args.endpoint.reach()?)
            .await?)
    })
    .await
}

// ── health (fleet-wide aggregate) ────────────────────────────────────
// An explicit, on-demand fan-out: probe every registered backend once and
// project each into the generic `contract::health::Health` enum. This is NOT a
// cached poll and is deliberately kept OFF the hot read paths — `service.list`,
// `containers.list`, and `system.list` must not trigger a live fan-out (the
// ≤500ms read-budget / no-live-fan-out-on-read-paths rule). Callers ask for the
// fleet health picture only when they want it, through this dedicated verb.

const HEALTH_PROBE_DEFAULT_MS: u64 = 1000;

#[derive::orca_struct(args)]
#[serde(rename_all = "camelCase", default)]
pub struct ServiceHealthArgs {
    #[arg(long)]
    #[orca(
        description = "Probe only this provider. Omit for the fleet-wide aggregate across every registered backend."
    )]
    pub service: Option<String>,
    #[arg(long, default_value = "")]
    #[orca(description = "Instance name for a single-provider probe.")]
    pub instance: String,
    #[arg(long = "route")]
    #[orca(
        description = "Reachability routes for a single-provider probe, repeatable, each `kind:scheme://host[:port]` (see `service.deploy --route`). Probed in priority order until one answers."
    )]
    pub routes: Vec<String>,
    #[arg(long, default_value = "")]
    #[orca(description = "Deploy-target host the instance runs on, for a single-provider probe.")]
    pub host: String,
    #[arg(long, default_value = "")]
    #[orca(description = "API token / credential for a single-provider probe.")]
    pub token: String,
    #[arg(long)]
    #[orca(
        description = "Per-backend probe timeout in milliseconds (clamped to [100, 5000]; default 1000). Bounds the aggregate so one slow backend can't stall it."
    )]
    pub timeout_ms: Option<u64>,
}

impl std::fmt::Debug for ServiceHealthArgs {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ServiceHealthArgs")
            .field("service", &self.service)
            .field("instance", &self.instance)
            .field("routes", &self.routes)
            .field("host", &self.host)
            .field("token", &"<redacted>")
            .field("timeout_ms", &self.timeout_ms)
            .finish()
    }
}

#[derive(Serialize, Deserialize, JsonSchema, Debug)]
#[serde(rename_all = "camelCase")]
#[schemars(description = "One backend's projected health in the fleet aggregate.")]
pub struct ServiceHealthRow {
    pub provider: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "Which registered instance this row reports on. `None` when the provider has no registered instance — the row is then a statement about the REGISTRY, not about the software's health (#615)."
    )]
    pub instance: Option<String>,
    pub health: contract::health::Health,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[schemars(description = "What this row needs, and the fixes.")]
    pub remedies: Vec<contract::Remedy>,
}

#[derive(Serialize, Deserialize, JsonSchema, Debug)]
#[serde(rename_all = "camelCase")]
pub struct ServiceHealthOutput {
    #[serde(default)]
    #[schemars(description = "One row per probed backend, sorted by provider name.")]
    pub services: Vec<ServiceHealthRow>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[schemars(
        description = "Per-backend probe failures (timeouts, transport errors). Recorded, not fatal — a failing backend still appears in `services` as `unknown`."
    )]
    pub errors: Vec<String>,
}

/// Probe one backend's health under a hard per-backend timeout. A slow, hung, or
/// erroring backend maps to [`Health::Unknown`](contract::health::Health::Unknown)
/// and its failure is returned to be recorded — never fatal — so one bad backend
/// can't stall the fleet aggregate. `healthy` → `Healthy`, `!healthy` →
/// `Unhealthy`; richer per-backend `Health` is a follow-up.
async fn probe(
    backend: Arc<dyn service::ServiceBackend>,
    instance: String,
    routes: Routes,
    timeout: std::time::Duration,
) -> (contract::health::Health, Option<String>, Option<String>) {
    use contract::health::Health;
    match tokio::time::timeout(timeout, backend.status(&instance, &routes)).await {
        Ok(Ok(status)) => {
            let health = if status.healthy {
                Health::Healthy
            } else {
                Health::Unhealthy
            };
            let detail = (!status.detail.is_empty()).then_some(status.detail);
            (health, detail, None)
        }
        Ok(Err(e)) => (Health::Unknown, None, Some(e.to_string())),
        Err(_) => (
            Health::Unknown,
            None,
            Some(format!(
                "status probe timed out after {}ms",
                timeout.as_millis()
            )),
        ),
    }
}

#[orca_tool(
    id = "9664f304-75e3-76dc-b26d-40c4f21bad4f",
    domain = "service",
    verb = "health",
    tool_callable = true,
    description = "Fleet-wide service health. With no `--service`, probes every REGISTERED INSTANCE concurrently (each under a short timeout) and returns a typed row per instance, projected into the generic `contract::health::Health` enum. A provider with no registered instance reports `unknown` and says so — it is not probed, because there is no address to probe, and a provider nobody registered is not a provider that is down. Register one with `service.instance.create --route`. With `--service`, probes just that named provider using the endpoint given on the call. This is an explicit on-demand aggregate — not a cached poll, and never wired into `service.list`/`containers.list`/`system.list` hot reads."
)]
async fn service_health(
    args: ServiceHealthArgs,
    _ctx: &contract::ToolCtx,
) -> anyhow::Result<ServiceHealthOutput> {
    let timeout = std::time::Duration::from_millis(
        args.timeout_ms
            .unwrap_or(HEALTH_PROBE_DEFAULT_MS)
            .clamp(100, 5000),
    );

    if let Some(name) = args.service.as_deref().filter(|s| !s.is_empty()) {
        return probe_named(name, &args, timeout).await;
    }
    Ok(probe_registered_instances(timeout).await)
}

async fn probe_named(
    name: &str,
    args: &ServiceHealthArgs,
    timeout: std::time::Duration,
) -> anyhow::Result<ServiceHealthOutput> {
    let backend = backend_for(name)?;
    let (health, detail, error) = probe(
        backend,
        args.instance.clone(),
        build_routes(&args.routes)?,
        timeout,
    )
    .await;
    let mut errors = Vec::new();
    if let Some(e) = error {
        errors.push(format!("{name}: {e}"));
    }
    Ok(ServiceHealthOutput {
        services: vec![ServiceHealthRow {
            provider: name.to_owned(),
            instance: (!args.instance.is_empty()).then(|| args.instance.clone()),
            health,
            detail,
            remedies: Vec::new(),
        }],
        errors,
    })
}

fn unregistered_remedy(provider: &str) -> contract::Remedy {
    let plain = provider
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'));
    let steps = contract::ManualSteps::new("only the operator knows where the instance answers")
        .step(
            "Register an instance of this provider",
            "Name it `<provider>/<instance>` and give the URL it answers on.",
        );
    let steps = if plain {
        steps
            .command(format!(
                "orca service instance create --name {provider}/main --route <url>"
            ))
            .verify(format!("orca service health --service {provider}"))
    } else {
        steps
    };
    contract::Remedy::new(
        "service.unregistered",
        "no instance of this provider is registered",
    )
    .cause(format!(
        "no `{}` instance is registered, so there is no route to probe",
        provider.escape_debug()
    ))
    .action(steps)
}

async fn probe_registered_instances(timeout: std::time::Duration) -> ServiceHealthOutput {
    let mut handles = Vec::new();
    let mut errors: Vec<String> = Vec::new();
    let mut services: Vec<ServiceHealthRow> = Vec::new();

    for backend in service::backends() {
        let provider = backend.provider().to_owned();
        let registered = match crate::service_instance::instances_of(&provider) {
            Ok(rows) => rows,
            Err(e) => {
                errors.push(format!("{provider}: read instance registry: {e:#}"));
                Vec::new()
            }
        };
        if registered.is_empty() {
            services.push(ServiceHealthRow {
                provider: provider.clone(),
                instance: None,
                health: contract::health::Health::Unknown,
                detail: Some(format!(
                    "no instance registered for `{provider}` — register one with \
                     `service.instance.create` so there is a route to probe"
                )),
                remedies: vec![unregistered_remedy(&provider)],
            });
            continue;
        }
        for row in registered {
            let instance = crate::service_instance::split_key(&row.name)
                .map_or_else(|| row.name.clone(), |(_, i)| i.to_owned());
            let backend = Arc::clone(&backend);
            let provider = provider.clone();
            let routes = row.routes;
            let probed = instance.clone();
            handles.push(tokio::spawn(async move {
                let (health, detail, error) = probe(backend, probed, routes, timeout).await;
                (provider, instance, health, detail, error)
            }));
        }
    }

    for handle in handles {
        match handle.await {
            Ok((provider, instance, health, detail, error)) => {
                if let Some(e) = error {
                    errors.push(format!("{provider}/{instance}: {e}"));
                }
                services.push(ServiceHealthRow {
                    provider,
                    instance: Some(instance),
                    health,
                    detail,
                    remedies: Vec::new(),
                });
            }
            Err(join_err) => errors.push(format!("probe task failed to join: {join_err}")),
        }
    }
    services.sort_by(|a, b| (&a.provider, &a.instance).cmp(&(&b.provider, &b.instance)));
    ServiceHealthOutput { services, errors }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct FakeTarget {
        host: &'static str,
        runtime: Runtime,
        kind: TargetKind,
        caps: Vec<DeployCapability>,
        endpoint: &'static str,
    }

    #[async_trait::async_trait]
    impl DeployTarget for FakeTarget {
        fn host(&self) -> &str {
            self.host
        }
        fn runtime(&self) -> Runtime {
            self.runtime
        }
        fn kind(&self) -> TargetKind {
            self.kind
        }
        fn capabilities(&self) -> Vec<DeployCapability> {
            self.caps.clone()
        }
        fn endpoint(&self) -> String {
            self.endpoint.to_owned()
        }
    }

    fn fake(
        host: &'static str,
        kind: TargetKind,
        caps: &[DeployCapability],
    ) -> Arc<dyn DeployTarget> {
        Arc::new(FakeTarget {
            host,
            runtime: Runtime::Docker,
            kind,
            caps: caps.to_vec(),
            endpoint: "",
        })
    }

    fn member(host: &str, aliases: &[&str], is_local: bool) -> MemberNames {
        MemberNames {
            host: host.into(),
            aliases: aliases.iter().map(ToString::to_string).collect(),
            is_local,
        }
    }

    #[test]
    fn resolve_member_prefers_exact_names_and_refuses_ambiguity() {
        let fleet = [
            member("node-11.lan", &["media.example.com"], false),
            member("node-11", &[], false),
            member("node-12", &[], true),
        ];
        assert_eq!(resolve_member("node-11.", &fleet).unwrap(), Some(1));
        assert_eq!(resolve_member("node-11.lan", &fleet).unwrap(), Some(0));
        assert_eq!(resolve_member("media", &fleet).unwrap(), Some(0));
        assert_eq!(resolve_member("localhost", &fleet).unwrap(), Some(2));
        assert_eq!(resolve_member("node-12.lan", &fleet).unwrap(), Some(2));
        assert_eq!(resolve_member("node-16", &fleet).unwrap(), None);
        let twins = [
            member("node-11.a.lan", &[], false),
            member("node-11.b.lan", &[], false),
        ];
        assert!(resolve_member("node-11", &twins).is_err());
        assert_eq!(
            resolve_member("10.0.0.15", &[member("10.0.0.16", &[], false)]).unwrap(),
            None
        );
    }

    #[test]
    fn an_unverified_bind_warning_reaches_the_deploy_detail() {
        assert_eq!(with_warning(None, "w"), "warning: w");
        assert_eq!(
            with_warning(Some("started".into()), "w"),
            "started; warning: w"
        );
    }

    #[test]
    fn deploy_list_scrubs_endpoint_credentials() {
        let t: Arc<dyn DeployTarget> = Arc::new(FakeTarget {
            host: "scrub-host",
            runtime: Runtime::Docker,
            kind: TargetKind::Cli,
            caps: vec![DeployCapability::Launch],
            endpoint: "https://admin:hunter2@scrub-host:2376/api?token=abc",
        });
        let uuid = utils::id::Id::mint();
        deploy_target::register_target(uuid.clone(), Arc::clone(&t));
        let out = deploy_list(DeployListArgs {}, &test_ctx());
        deploy_target::deregister_target(&t.id());
        let row = out.targets.iter().find(|r| r.id == uuid).expect("listed");
        assert_eq!(row.endpoint, "https://scrub-host:2376/api");
        assert_eq!(row.host, "scrub-host");
    }

    fn two_docker_targets() -> Vec<(utils::id::Id, Arc<dyn DeployTarget>)> {
        let all: Vec<Arc<dyn DeployTarget>> = vec![
            fake("node-a", TargetKind::Cli, &[DeployCapability::Launch]),
            fake("node-a", TargetKind::Dockge, &[DeployCapability::Launch]),
            fake("node-b", TargetKind::Cli, &[DeployCapability::Stop]),
        ];
        all.into_iter()
            .map(|t| (utils::id::Id::mint(), t))
            .collect()
    }

    #[test]
    fn explicit_target_id_selects_exactly_that_target() {
        let all = two_docker_targets();
        let want = all[1].0.to_string();
        let got = select_deploy_target(all.clone(), Some(&want), "", Runtime::Docker).unwrap();
        assert_eq!(got.kind(), TargetKind::Dockge);
        let got =
            select_deploy_target(all.clone(), Some(&want), "NODE-A.", Runtime::Docker).unwrap();
        assert_eq!(got.kind(), TargetKind::Dockge);
        let err = select_deploy_target(all, Some(&want), "node-b", Runtime::Docker)
            .err()
            .expect("host mismatch")
            .to_string();
        assert!(err.contains("node-a"), "{err}");
    }

    #[test]
    fn explicit_target_without_launch_or_runtime_is_rejected() {
        let all = two_docker_targets();
        let no_launch = all[2].0.to_string();
        assert!(
            select_deploy_target(all.clone(), Some(&no_launch), "node-b", Runtime::Docker).is_err()
        );
        let ok = all[0].0.to_string();
        assert!(select_deploy_target(all, Some(&ok), "node-a", Runtime::Lxc).is_err());
    }

    #[test]
    fn unknown_or_malformed_target_id_is_rejected() {
        let unknown = "0b6f2c1e-3d4a-7f5b-8c9d-0e1f2a3b4c5d".to_owned();
        assert!(
            select_deploy_target(
                two_docker_targets(),
                Some(&unknown),
                "node-a",
                Runtime::Docker
            )
            .is_err()
        );
        assert!(
            select_deploy_target(
                two_docker_targets(),
                Some("nope"),
                "node-a",
                Runtime::Docker
            )
            .is_err()
        );
    }

    #[test]
    fn blank_target_id_fails_to_parse() {
        let parsed: Result<ServiceCreateArgs, _> =
            serde_json::from_value(serde_json::json!({ "targetId": "" }));
        assert!(parsed.is_err());
    }

    #[test]
    fn blank_target_id_is_invalid() {
        for blank in ["", "  "] {
            let err =
                select_deploy_target(two_docker_targets(), Some(blank), "node-a", Runtime::Docker)
                    .err()
                    .expect("blank rejected")
                    .to_string();
            assert!(err.contains("blank"), "{err}");
        }
    }

    #[test]
    fn omitted_target_id_defaults_only_when_unambiguous() {
        let all = two_docker_targets();
        let ids: Vec<String> = all[..2].iter().map(|(u, _)| u.to_string()).collect();
        let err = select_deploy_target(all, None, "node-a", Runtime::Docker)
            .err()
            .expect("ambiguous")
            .to_string();
        for id in &ids {
            assert!(err.contains(id), "{err}");
        }

        let t = fake("node-a", TargetKind::Cli, &[DeployCapability::Launch]);
        let single = vec![(utils::id::Id::mint(), t)];
        let got = select_deploy_target(single, None, "node-a", Runtime::Docker).unwrap();
        assert_eq!(got.kind(), TargetKind::Cli);

        assert!(
            select_deploy_target(two_docker_targets(), None, "node-b", Runtime::Docker).is_err()
        );
    }

    fn sample_args() -> EndpointArgs {
        EndpointArgs {
            service: "audiobookshelf".into(),
            instance: "main".into(),
            routes: vec!["lan_v4:http://host:13378".into()],
            host: "node-a".into(),
            runtime: Some("docker".into()),
            method: Some("tar".into()),
            token: "secret".into(),
        }
    }

    // #615: the args carry an ADDRESS (routes) and a handle, not a descriptor
    // object. `target_host`/`token` are gone from the call path entirely — no
    // backend ever read them, and a token is a secret that does not belong in a
    // reachability argument.
    #[test]
    fn args_yield_routes_and_the_two_reads_derived_from_them() {
        let args = sample_args();
        let routes = args.reach().expect("routes build");
        assert_eq!(args.instance, "main");
        assert_eq!(routes.primary_url(), "http://host:13378");
        assert_eq!(routes.publish_port(0), 13378);
        assert_eq!(args.runtime(), Some(Runtime::Docker));
        assert_eq!(args.method.as_deref(), Some("tar"));
    }

    #[test]
    fn runtime_is_none_when_absent_or_unparseable() {
        let mut args = sample_args();
        args.runtime = None;
        assert!(args.runtime().is_none());

        // An unknown runtime string drops to None rather than failing the call.
        args.runtime = Some("bogus".into());
        assert!(args.runtime().is_none());
    }

    #[test]
    fn runtime_variants_parse() {
        for (s, want) in [
            ("docker", Runtime::Docker),
            ("podman", Runtime::Podman),
            ("lxc", Runtime::Lxc),
            ("vm", Runtime::Vm),
        ] {
            let mut args = sample_args();
            args.runtime = Some(s.into());
            assert_eq!(args.runtime(), Some(want), "runtime {s}");
        }
    }

    #[test]
    fn backend_for_unknown_errors() {
        // No service plugin is loaded in a unit-test process, so any lookup
        // fails with a descriptive error.
        let Err(err) = backend_for("does-not-exist") else {
            panic!("expected error for unknown backend");
        };
        assert!(err.to_string().contains("does-not-exist"), "got: {err}");
    }

    #[test]
    fn endpoint_args_deserialize_defaults() {
        // Only the required fields; the rest fall back via serde `default`.
        let args: EndpointArgs =
            serde_json::from_str(r#"{"service":"svc","instance":"i"}"#).unwrap();
        assert_eq!(args.service, "svc");
        assert_eq!(args.instance, "i");
        assert!(args.routes.is_empty());
        assert_eq!(args.host, "");
        assert!(args.runtime.is_none());
        assert!(args.method.is_none());
        assert_eq!(args.token, "");
    }

    #[test]
    fn list_output_serializes_camel_case() {
        let out = ServiceListOutput {
            providers: vec![],
            next_cursor: None,
            total: None,
        };
        let v = serde_json::to_value(&out).unwrap();
        assert!(v["providers"].as_array().unwrap().is_empty());
    }

    #[test]
    fn ok_output_serializes() {
        let v = serde_json::to_value(OkOutput { ok: true }).unwrap();
        assert_eq!(v["ok"], true);
    }

    #[test]
    fn update_args_nest_endpoint_and_from() {
        let args: ServiceUpdateArgs = serde_json::from_str(
            r#"{"action":"restore","endpoint":{"service":"svc","instance":"i"},"from":"/tmp/backup.tar"}"#,
        )
        .unwrap();
        assert_eq!(args.action, Some(ServiceUpdateAction::Restore));
        assert_eq!(args.endpoint.service, "svc");
        assert_eq!(args.endpoint.instance, "i");
        assert_eq!(args.from.as_deref(), Some("/tmp/backup.tar"));
    }

    #[test]
    fn update_args_default_config_is_empty() {
        let args: ServiceUpdateArgs =
            serde_json::from_str(r#"{"endpoint":{"service":"svc","instance":"i"}}"#).unwrap();
        assert_eq!(args.config, "");
        assert_eq!(args.endpoint.service, "svc");
    }

    #[test]
    fn create_args_default_action_is_none() {
        let args: ServiceCreateArgs =
            serde_json::from_str(r#"{"endpoint":{"service":"svc","instance":"i"}}"#).unwrap();
        assert!(args.action.is_none());
        assert_eq!(args.endpoint.service, "svc");
        assert!(!args.loopback_publish);
    }

    #[test]
    fn create_args_take_an_explicit_loopback_publish_opt_in() {
        let args: ServiceCreateArgs = serde_json::from_str(
            r#"{"endpoint":{"service":"svc","instance":"i"},"loopbackPublish":true}"#,
        )
        .unwrap();
        assert!(args.loopback_publish);
    }

    #[test]
    fn health_args_default_to_fleet_wide() {
        // No `service` field → fleet-wide aggregate; endpoint fields default empty.
        let args: ServiceHealthArgs = serde_json::from_str(r"{}").unwrap();
        assert!(args.service.is_none());
        assert!(args.routes.is_empty());
        assert!(args.timeout_ms.is_none());
    }

    #[test]
    fn health_output_serializes_and_hides_empty_errors() {
        let out = ServiceHealthOutput {
            services: vec![ServiceHealthRow {
                provider: "abs".into(),
                instance: Some("main".into()),
                health: contract::health::Health::Healthy,
                detail: None,
                remedies: Vec::new(),
            }],
            errors: vec![],
        };
        let v = serde_json::to_value(&out).unwrap();
        assert_eq!(v["services"][0]["provider"], "abs");
        assert_eq!(v["services"][0]["health"], "healthy");
        assert!(v.get("errors").is_none(), "empty errors must be skipped");
        assert!(
            v["services"][0].get("detail").is_none(),
            "absent detail must be skipped"
        );
    }

    #[serial_test::serial(service_registry)]
    #[test]
    fn health_output_round_trips_empty_services_and_errors() {
        // Regression guard: the healthy, no-peer case serializes without an
        // `errors` (and possibly `services`) field, and must deserialize back.
        let out = ServiceHealthOutput {
            services: vec![],
            errors: vec![],
        };
        let json = serde_json::to_string(&out).unwrap();
        let back: ServiceHealthOutput =
            serde_json::from_str(&json).expect("empty output must round-trip");
        assert!(back.services.is_empty());
        assert!(back.errors.is_empty());
        // Also tolerate a payload that omits `services` entirely.
        let back: ServiceHealthOutput = serde_json::from_str("{}").unwrap();
        assert!(back.services.is_empty());
        assert!(back.errors.is_empty());
    }

    // A backend whose `status()` behavior is fully scripted for probe tests.
    struct FakeBackend {
        name: &'static str,
        outcome: Outcome,
    }
    enum Outcome {
        Healthy,
        Unhealthy,
        Error,
        Hang,
    }
    impl service::ServiceBackend for FakeBackend {
        fn provider(&self) -> &str {
            self.name
        }
        fn runtimes(&self) -> Vec<Runtime> {
            vec![]
        }
        fn default_port(&self) -> u16 {
            0
        }
        fn status<'a>(
            &'a self,
            _instance: &'a str,
            _routes: &'a Routes,
        ) -> service::BoxFuture<'a, Result<ServiceStatus, service::ServiceError>> {
            Box::pin(async move {
                match self.outcome {
                    Outcome::Healthy => Ok(ServiceStatus {
                        healthy: true,
                        detail: "up".into(),
                        ..Default::default()
                    }),
                    Outcome::Unhealthy => Ok(ServiceStatus {
                        healthy: false,
                        ..Default::default()
                    }),
                    Outcome::Error => Err(service::ServiceError::Transport("boom".into())),
                    Outcome::Hang => {
                        tokio::time::sleep(std::time::Duration::from_mins(1)).await;
                        Ok(ServiceStatus::default())
                    }
                }
            })
        }
    }

    fn probe_now(outcome: Outcome) -> (contract::health::Health, Option<String>, Option<String>) {
        let backend = Arc::new(FakeBackend {
            name: "fake",
            outcome,
        });
        tokio::runtime::Runtime::new().unwrap().block_on(probe(
            backend,
            "main".to_owned(),
            Routes::new(),
            std::time::Duration::from_millis(200),
        ))
    }

    #[test]
    fn probe_maps_healthy_to_healthy_with_detail() {
        let (health, detail, error) = probe_now(Outcome::Healthy);
        assert_eq!(health, contract::health::Health::Healthy);
        assert_eq!(detail.as_deref(), Some("up"));
        assert!(error.is_none());
    }

    #[test]
    fn probe_maps_unhealthy_to_unhealthy() {
        let (health, detail, error) = probe_now(Outcome::Unhealthy);
        assert_eq!(health, contract::health::Health::Unhealthy);
        assert!(detail.is_none());
        assert!(error.is_none());
    }

    #[test]
    fn probe_error_maps_to_unknown_and_records() {
        let (health, _detail, error) = probe_now(Outcome::Error);
        assert_eq!(health, contract::health::Health::Unknown);
        assert!(error.unwrap().contains("boom"));
    }

    #[test]
    fn probe_timeout_maps_to_unknown_and_records() {
        let (health, _detail, error) = probe_now(Outcome::Hang);
        assert_eq!(health, contract::health::Health::Unknown);
        assert!(error.unwrap().contains("timed out"));
    }

    // ── async tool handlers (no backend loaded in a unit-test process) ─────────

    fn test_ctx() -> contract::ToolCtx {
        use contract::config::{Config, Model};
        static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let n = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("orca-svc-ctx-{}-{}", std::process::id(), n));
        contract::ToolCtx::new(Arc::new(Config {
            anthropic_api_key: None,
            lmstudio_url: String::new(),
            ollama_url: String::new(),
            default_model: Model::LMStudio {
                id: String::new(),
                url: String::new(),
            },
            app_dir: dir.clone(),
            memory_root: dir.clone(),
            db_path: dir.join("svc-test.db"),
            ports: contract::config::Ports::default(),
            env: contract::config::OrcaEnv::default(),
            dev_mode: contract::config::DevMode::Off,
        }))
    }

    fn rt() -> tokio::runtime::Runtime {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("build current-thread runtime")
    }

    #[serial_test::serial(service_registry)]
    #[test]
    fn service_list_empty_without_backends() {
        // No service plugin registers in a unit-test process, so the list is
        // empty and paging reports no cursor and a zero total.
        let out = service_list(ServiceListArgs::default(), &test_ctx());
        assert!(out.providers.is_empty());
        assert!(out.next_cursor.is_none());
        assert_eq!(out.total, Some(0));
    }

    #[test]
    fn service_create_requires_action() {
        let args = ServiceCreateArgs {
            action: None,
            endpoint: sample_args(),
            target_id: None,
            loopback_publish: false,
        };
        // ServiceCreateOutput is not Debug, so unwrap the error via a match.
        let Err(err) = rt().block_on(service_create(args, &test_ctx())) else {
            panic!("expected an error when action is absent");
        };
        assert!(
            err.to_string().contains("`action` is required"),
            "got: {err}"
        );
    }

    #[test]
    fn service_create_unknown_backend_errors_after_action_check() {
        // With a valid action but no registered backend, the backend lookup is
        // what fails (proving the action guard passed first).
        let args = ServiceCreateArgs {
            action: Some(ServiceCreateAction::Backup),
            endpoint: sample_args(),
            target_id: None,
            loopback_publish: false,
        };
        let Err(err) = rt().block_on(service_create(args, &test_ctx())) else {
            panic!("expected an error for an unregistered backend");
        };
        assert!(
            err.to_string().contains("no service backend named"),
            "got: {err}"
        );
    }

    #[test]
    fn service_update_requires_action() {
        let args = ServiceUpdateArgs {
            action: None,
            endpoint: sample_args(),
            config: "{}".into(),
            from: None,
        };
        let err = rt()
            .block_on(service_update(args, &test_ctx()))
            .unwrap_err();
        assert!(
            err.to_string().contains("`action` is required"),
            "got: {err}"
        );
    }

    #[test]
    fn service_update_unknown_backend_errors() {
        let args = ServiceUpdateArgs {
            action: Some(ServiceUpdateAction::Configure),
            endpoint: sample_args(),
            config: "{}".into(),
            from: None,
        };
        let err = rt()
            .block_on(service_update(args, &test_ctx()))
            .unwrap_err();
        assert!(
            err.to_string().contains("no service backend named"),
            "got: {err}"
        );
    }

    #[serial_test::serial(service_registry)]
    #[test]
    fn service_detail_unknown_backend_errors() {
        let args = ServiceDetailArgs {
            view: ServiceDetailView::Status,
            endpoint: sample_args(),
        };
        let err = rt()
            .block_on(service_detail(args, &test_ctx()))
            .unwrap_err();
        assert!(
            err.to_string().contains("no service backend named"),
            "got: {err}"
        );
    }

    #[serial_test::serial(service_registry)]
    #[test]
    fn service_health_single_unknown_backend_errors() {
        // A named provider that isn't registered fails the whole call (there is a
        // concrete backend to probe, so an unknown name is a hard error).
        let args = ServiceHealthArgs {
            service: Some("does-not-exist".into()),
            ..Default::default()
        };
        let err = rt()
            .block_on(service_health(args, &test_ctx()))
            .unwrap_err();
        assert!(
            err.to_string().contains("no service backend named"),
            "got: {err}"
        );
    }

    #[serial_test::serial(service_registry)]
    #[test]
    fn service_health_fleet_wide_empty_when_no_backends() {
        // Fleet-wide with no registered backends returns no rows and no errors.
        let out = rt()
            .block_on(service_health(ServiceHealthArgs::default(), &test_ctx()))
            .unwrap();
        assert!(out.services.is_empty());
        assert!(out.errors.is_empty());
    }

    #[serial_test::serial(service_registry)]
    #[test]
    fn service_health_timeout_ms_clamps_below_floor() {
        // A sub-100ms request is clamped up to the 100ms floor; with no backends
        // the aggregate is still empty, but the clamp path is exercised.
        let args = ServiceHealthArgs {
            timeout_ms: Some(1),
            ..Default::default()
        };
        let out = rt().block_on(service_health(args, &test_ctx())).unwrap();
        assert!(out.services.is_empty());
    }

    // A backend that implements the full lifecycle surface (deploy/backup/
    // restore/configure/status) so the success arms of the tool handlers are
    // exercised, not just their error guards. `configure` records the config
    // payload it received so the test can assert it was forwarded verbatim.
    struct LifecycleBackend {
        name: String,
        got_config: Arc<std::sync::Mutex<Option<String>>>,
    }
    impl service::ServiceBackend for LifecycleBackend {
        fn provider(&self) -> &str {
            &self.name
        }
        fn runtimes(&self) -> Vec<Runtime> {
            vec![Runtime::Docker]
        }
        fn default_port(&self) -> u16 {
            13378
        }
        fn workload_spec<'a>(
            &'a self,
            _runtime: Runtime,
            _instance: &'a str,
            _routes: &'a Routes,
        ) -> service::BoxFuture<'a, Result<deploy_target::WorkloadSpec, service::ServiceError>>
        {
            Box::pin(async move { Ok(deploy_target::WorkloadSpec::new("wl")) })
        }
        fn backup<'a>(
            &'a self,
            instance: &'a str,
            _runtime: Option<Runtime>,
            _method: Option<&'a str>,
        ) -> service::BoxFuture<'a, Result<BackupArtifact, service::ServiceError>> {
            let instance = instance.to_owned();
            let provider = self.name.clone();
            Box::pin(async move {
                Ok(BackupArtifact {
                    service: provider,
                    instance,
                    path: "/snap.tar".into(),
                    ..Default::default()
                })
            })
        }
        fn restore<'a>(
            &'a self,
            _instance: &'a str,
            _runtime: Option<Runtime>,
            _method: Option<&'a str>,
            _from: &'a BackupArtifact,
        ) -> service::BoxFuture<'a, Result<(), service::ServiceError>> {
            Box::pin(async move { Ok(()) })
        }
        fn configure<'a>(
            &'a self,
            _instance: &'a str,
            _routes: &'a Routes,
            config: &'a str,
        ) -> service::BoxFuture<'a, Result<(), service::ServiceError>> {
            let slot = Arc::clone(&self.got_config);
            let config = config.to_owned();
            Box::pin(async move {
                *slot.lock().unwrap() = Some(config);
                Ok(())
            })
        }
        fn status<'a>(
            &'a self,
            _instance: &'a str,
            _routes: &'a Routes,
        ) -> service::BoxFuture<'a, Result<ServiceStatus, service::ServiceError>> {
            Box::pin(async move {
                Ok(ServiceStatus {
                    healthy: true,
                    detail: "running".into(),
                    ..Default::default()
                })
            })
        }
    }

    // Register a lifecycle backend under a unique-per-test name; the returned
    // guard deregisters it on drop so the process-global registry is left clean.
    struct Registered {
        name: String,
        config: Arc<std::sync::Mutex<Option<String>>>,
    }
    impl Drop for Registered {
        fn drop(&mut self) {
            service::deregister_backend(&self.name);
        }
    }
    fn register_lifecycle(name: &str) -> Registered {
        let config = Arc::new(std::sync::Mutex::new(None));
        service::register_backend(Arc::new(LifecycleBackend {
            name: name.to_owned(),
            got_config: Arc::clone(&config),
        }));
        Registered {
            name: name.to_owned(),
            config,
        }
    }

    fn args_for(service: &str) -> EndpointArgs {
        let mut a = sample_args();
        a.service = service.to_owned();
        a
    }

    #[serial_test::serial(service_registry)]
    #[test]
    fn service_create_backup_success_returns_artifact() {
        let _g = register_lifecycle("lc-backup");
        let args = ServiceCreateArgs {
            action: Some(ServiceCreateAction::Backup),
            endpoint: args_for("lc-backup"),
            target_id: None,
            loopback_publish: false,
        };
        let out = rt().block_on(service_create(args, &test_ctx())).unwrap();
        let ServiceCreateOutput::Backup(b) = out else {
            panic!("expected a Backup output");
        };
        assert_eq!(b.artifact.service, "lc-backup");
        assert_eq!(b.artifact.instance, "main");
        assert_eq!(b.artifact.path, "/snap.tar");
    }

    #[serial_test::serial(service_registry)]
    #[test]
    fn service_create_deploy_requires_runtime() {
        let _g = register_lifecycle("lc-noruntime");
        let mut ep = args_for("lc-noruntime");
        ep.runtime = None;
        let args = ServiceCreateArgs {
            action: Some(ServiceCreateAction::Deploy),
            endpoint: ep,
            target_id: None,
            loopback_publish: false,
        };
        let Err(err) = rt().block_on(service_create(args, &test_ctx())) else {
            panic!("expected error when runtime is absent for deploy");
        };
        assert!(
            err.to_string().contains("--runtime is required"),
            "got: {err}"
        );
    }

    #[serial_test::serial(service_registry)]
    #[test]
    fn service_create_deploy_no_target_errors() {
        // A registered backend produces a WorkloadSpec, but no deploy target is
        // registered in a unit-test process, so target resolution fails.
        let _g = register_lifecycle("lc-notarget");
        let args = ServiceCreateArgs {
            action: Some(ServiceCreateAction::Deploy),
            endpoint: args_for("lc-notarget"),
            target_id: None,
            loopback_publish: false,
        };
        let Err(err) = rt().block_on(service_create(args, &test_ctx())) else {
            panic!("expected error when no deploy target exists");
        };
        let msg = err.to_string();
        assert!(msg.contains("no deploy target on host"), "got: {msg}");
        assert!(msg.contains("node-a"), "should name the host: {msg}");
    }

    #[serial_test::serial(service_registry)]
    #[test]
    fn service_update_configure_forwards_config_and_oks() {
        let g = register_lifecycle("lc-config");
        let args = ServiceUpdateArgs {
            action: Some(ServiceUpdateAction::Configure),
            endpoint: args_for("lc-config"),
            config: r#"{"k":"v"}"#.into(),
            from: None,
        };
        let out = rt().block_on(service_update(args, &test_ctx())).unwrap();
        assert!(out.ok);
        assert_eq!(g.config.lock().unwrap().as_deref(), Some(r#"{"k":"v"}"#));
    }

    #[serial_test::serial(service_registry)]
    #[test]
    fn service_update_restore_success_oks() {
        let _g = register_lifecycle("lc-restore");
        let args = ServiceUpdateArgs {
            action: Some(ServiceUpdateAction::Restore),
            endpoint: args_for("lc-restore"),
            config: "{}".into(),
            from: Some("/backups/x.tar".into()),
        };
        let out = rt().block_on(service_update(args, &test_ctx())).unwrap();
        assert!(out.ok);
    }

    #[serial_test::serial(service_registry)]
    #[test]
    fn service_update_restore_requires_nonempty_from() {
        // An empty `from` is rejected before the backend is invoked.
        let _g = register_lifecycle("lc-emptyfrom");
        let args = ServiceUpdateArgs {
            action: Some(ServiceUpdateAction::Restore),
            endpoint: args_for("lc-emptyfrom"),
            config: "{}".into(),
            from: Some(String::new()),
        };
        let err = rt()
            .block_on(service_update(args, &test_ctx()))
            .unwrap_err();
        assert!(err.to_string().contains("`from` is required"), "got: {err}");
    }

    #[serial_test::serial(service_registry)]
    #[test]
    fn service_detail_status_success() {
        let _g = register_lifecycle("lc-detail");
        let args = ServiceDetailArgs {
            view: ServiceDetailView::Status,
            endpoint: args_for("lc-detail"),
        };
        let status = rt().block_on(service_detail(args, &test_ctx())).unwrap();
        assert!(status.healthy);
        assert_eq!(status.detail, "running");
    }

    #[serial_test::serial(service_registry)]
    #[test]
    fn service_health_single_healthy_backend() {
        let _g = register_lifecycle("lc-health");
        let args = ServiceHealthArgs {
            service: Some("lc-health".into()),
            ..Default::default()
        };
        let out = rt().block_on(service_health(args, &test_ctx())).unwrap();
        assert_eq!(out.services.len(), 1);
        assert_eq!(out.services[0].provider, "lc-health");
        assert_eq!(out.services[0].health, contract::health::Health::Healthy);
        assert_eq!(out.services[0].detail.as_deref(), Some("running"));
        assert!(out.errors.is_empty());
    }

    // #615: a backend with NO registered instance used to be probed with a
    // default, address-less endpoint and the result rendered as a verdict —
    // this test asserted `Healthy` for a provider nothing had ever addressed.
    // That was the bug: the aggregate reported health it had not measured.
    #[serial_test::serial(service_registry)]
    #[test]
    fn a_provider_with_no_registered_instance_reports_unknown_not_healthy() {
        let _g = register_lifecycle("lc-fleet");
        let out = rt()
            .block_on(service_health(ServiceHealthArgs::default(), &test_ctx()))
            .unwrap();
        let row = out
            .services
            .iter()
            .find(|r| r.provider == "lc-fleet")
            .expect("a registered backend still appears in the fleet aggregate");

        assert_eq!(
            row.health,
            contract::health::Health::Unknown,
            "nothing was probed, so nothing is known"
        );
        assert!(
            row.instance.is_none(),
            "there is no instance to name: {:?}",
            row.instance
        );
        let detail = row.detail.as_deref().unwrap_or_default();
        assert!(
            detail.contains("no instance registered"),
            "the row explains the registry is empty: {detail}"
        );
        assert!(
            detail.contains("service.instance.create"),
            "and names the verb that fixes it: {detail}"
        );
        let remedy = row.remedies.first().expect("the row carries its remedy");
        assert_eq!(remedy.id, "service.unregistered");
        assert!(matches!(
            remedy.actions.first(),
            Some(contract::Remediation::Manual(m))
                if m.steps[0].command.as_deref().is_some_and(|c| c.contains("service instance create"))
        ));
    }

    #[test]
    fn backup_output_wraps_artifact() {
        let out = BackupOutput {
            artifact: BackupArtifact {
                service: "svc".into(),
                instance: "i".into(),
                path: "/p".into(),
                ..Default::default()
            },
        };
        let v = serde_json::to_value(&out).unwrap();
        assert_eq!(v["artifact"]["service"], "svc");
        assert_eq!(v["artifact"]["path"], "/p");
    }
}
