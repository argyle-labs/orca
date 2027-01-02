use std::collections::BTreeMap;
use std::sync::{Arc, RwLock};
use utils::json::UpstreamJson;

use anyhow::{Context, Result, anyhow, bail};
use contract::invocation_scope::{VerbGate, VerbGates};
use contract::{CallerIdentity, ToolCtx};
use openapi::surface::{ApiOp, ApiSurface, EndpointBinding, EndpointColumn, SurfaceKind};
use plugin_abi::{DbOp, DbRow, DbValue, SecretOp, ToolRole};
use utils::route::Route;

pub const ENDPOINT_ARG: &str = "endpoint";
const SHARED_ENDPOINTS: &str = "endpoints";
const REDACTED: &str = "***";
const MAX_ERROR_BODY: usize = 2048;

type Registry = BTreeMap<String, BTreeMap<String, Arc<ApiSurface>>>;

static SURFACES: RwLock<Registry> = RwLock::new(BTreeMap::new());

#[orca::object(serialize_only, no_schema, eq, rename_all = "camelCase")]
pub struct Plan {
    pub method: String,
    pub url: String,
    pub query: Vec<(String, String)>,
    pub body: UpstreamJson,
    pub endpoint: String,
    pub route: String,
}

#[orca::object(serialize_only, no_schema, eq, rename_all = "camelCase")]
#[orca(tag = "mode", content = "result")]
pub enum Outcome {
    Plan(Plan),
    Response(UpstreamJson),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpstreamError {
    pub tool: String,
    pub status: u16,
    pub body: String,
}

impl std::fmt::Display for UpstreamError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{}: upstream http {}: {}",
            self.tool, self.status, self.body
        )
    }
}

impl std::error::Error for UpstreamError {}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Forbidden {
    pub tool: String,
    pub reason: String,
}

impl std::fmt::Display for Forbidden {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.tool, self.reason)
    }
}

impl std::error::Error for Forbidden {}

#[derive(Debug, Clone)]
pub struct Invocation {
    caller: CallerIdentity,
    gates: VerbGates,
    apply_confirmed: bool,
    reaches: Vec<String>,
    system: bool,
    call_chain: Vec<String>,
    tool_calls: Vec<String>,
    call_budget: Arc<std::sync::atomic::AtomicUsize>,
    relay: Option<contract::mesh_relay::RelayState>,
}

const SYSTEM_ROLE: contract::roles::RoleName = contract::roles::RoleName::Read;

impl Invocation {
    pub fn from_ctx(ctx: &ToolCtx) -> Result<Self> {
        let caller = ctx
            .verified_caller()
            .cloned()
            .ok_or_else(|| anyhow!("api-surface calls require an authenticated caller"))?;
        Ok(Self {
            caller,
            gates: VerbGates::NONE
                .dry_run(ctx.dry_run())
                .local(ctx.local_transport())
                .second_factor(ctx.second_factor()),
            apply_confirmed: false,
            reaches: Vec::new(),
            system: false,
            call_chain: ctx.call_chain().to_vec(),
            tool_calls: Vec::new(),
            call_budget: match ctx.call_budget() {
                Some(budget) => Arc::clone(budget),
                None if !ctx.call_chain().is_empty() => {
                    Arc::new(std::sync::atomic::AtomicUsize::new(usize::MAX / 2))
                }
                None => Arc::default(),
            },
            relay: contract::mesh_relay::RelayState::capture(ctx),
        })
    }

    #[must_use]
    pub fn system() -> Self {
        Self {
            caller: CallerIdentity {
                user_id: String::new(),
                username: "orca-system".into(),
                role: SYSTEM_ROLE.as_str().into(),
                can_mutate: false,
                tool_domain: None,
            },
            gates: VerbGates::NONE,
            apply_confirmed: false,
            reaches: Vec::new(),
            system: true,
            call_chain: Vec::new(),
            tool_calls: Vec::new(),
            call_budget: Arc::default(),
            relay: None,
        }
    }

    #[must_use]
    pub const fn is_system(&self) -> bool {
        self.system
    }

    #[must_use]
    pub const fn caller(&self) -> &CallerIdentity {
        &self.caller
    }

    #[must_use]
    pub const fn child_may_apply(&self) -> bool {
        self.core_planned() && self.apply_confirmed && !self.dry_run()
    }

    const fn dry_run(&self) -> bool {
        self.gates.has(VerbGate::DryRun)
    }

    const fn local(&self) -> bool {
        self.gates.has(VerbGate::Local)
    }

    const fn second_factor(&self) -> bool {
        self.gates.has(VerbGate::SecondFactor)
    }

    const fn core_planned(&self) -> bool {
        self.gates.has(VerbGate::CorePlanned)
    }

    #[must_use]
    pub fn call_chain(&self) -> &[String] {
        &self.call_chain
    }

    #[must_use]
    pub const fn call_budget(&self) -> &Arc<std::sync::atomic::AtomicUsize> {
        &self.call_budget
    }

    #[must_use]
    pub fn tool_calls(&self) -> &[String] {
        &self.tool_calls
    }

    #[must_use]
    pub const fn relay(&self) -> Option<&contract::mesh_relay::RelayState> {
        self.relay.as_ref()
    }

    #[must_use]
    pub fn with_tool_calls(mut self, tool_calls: &[String]) -> Self {
        self.tool_calls = tool_calls.to_vec();
        self
    }

    #[must_use]
    pub fn for_plugin_invoke(
        mut self,
        outer_core_planned: bool,
        outer_role: &str,
        outer_reaches: &[String],
        args: &UpstreamJson,
    ) -> Self {
        self.reaches = outer_reaches.to_vec();
        let flag = |k: &str| args.get(k) == Some(&UpstreamJson::Bool(true));
        let dry_run = self.dry_run() || flag(contract::plan::DRY_RUN_FIELD);
        let second_factor = self.second_factor() && outer_role == "super-admin";
        self.gates = self
            .gates
            .core_planned(outer_core_planned)
            .dry_run(dry_run)
            .second_factor(second_factor);
        self.apply_confirmed =
            outer_core_planned && !dry_run && flag(contract::plan::APPLY_CONFIRMED_FIELD);
        self
    }

    #[must_use]
    pub fn for_backend(
        verb: &contract::invocation_scope::CoreVerb,
        targeted: bool,
        reaches: &[String],
    ) -> Self {
        let rank = dispatch::tool_roles::role_rank;
        let floor = if !targeted || rank(verb.role()) < rank("read") {
            "read"
        } else {
            verb.role()
        };
        let role = if rank(floor) < rank(&verb.caller().role) {
            floor.to_owned()
        } else {
            verb.caller().role.clone()
        };
        let gates = VerbGates::NONE
            .second_factor(verb.second_factor() && role == "super-admin")
            .dry_run(verb.dry_run())
            .local(verb.local())
            .core_planned(verb.core_planned());
        let inv = Self {
            gates,
            caller: CallerIdentity {
                user_id: verb.caller().user_id.clone(),
                username: verb.caller().username.clone(),
                role,
                can_mutate: verb.caller().can_mutate,
                tool_domain: None,
            },
            apply_confirmed: verb.core_planned() && !verb.dry_run(),
            reaches: Vec::new(),
            system: false,
            call_chain: verb.call_chain().to_vec(),
            tool_calls: Vec::new(),
            call_budget: match verb.call_budget() {
                Some(budget) => Arc::clone(budget),
                None if !verb.call_chain().is_empty() => {
                    Arc::new(std::sync::atomic::AtomicUsize::new(usize::MAX / 2))
                }
                None => Arc::default(),
            },
            relay: None,
        };
        if targeted {
            inv.with_reaches(reaches)
        } else {
            inv.unconfirmed()
        }
    }

    #[must_use]
    pub fn unconfirmed(mut self) -> Self {
        self.apply_confirmed = false;
        self.reaches = Vec::new();
        self
    }

    #[must_use]
    pub fn with_reaches(mut self, reaches: &[String]) -> Self {
        self.reaches = reaches.to_vec();
        self
    }
}

pub fn register(plugin: &str, surface: ApiSurface) -> Result<()> {
    db::plugin_tables::validate_principal(plugin)?;
    let prefix = format!("{plugin}.");
    let mut seen = std::collections::BTreeSet::new();
    for op in &surface.ops {
        if !op.tool.starts_with(&prefix) || op.tool.len() == prefix.len() {
            bail!(
                "surface `{}`: tool `{}` is outside plugin `{plugin}`",
                surface.surface,
                op.tool
            );
        }
        if !seen.insert(op.tool.as_str()) {
            bail!(
                "surface `{}`: duplicate tool `{}`",
                surface.surface,
                op.tool
            );
        }
    }
    let mut reg = SURFACES
        .write()
        .map_err(|_| anyhow!("surface registry poisoned"))?;
    let owned = reg.entry(plugin.to_owned()).or_default();
    for (name, other) in owned.iter() {
        if *name == surface.surface {
            continue;
        }
        if let Some(op) = other.ops.iter().find(|o| seen.contains(o.tool.as_str())) {
            bail!("tool `{}` already registered by surface `{name}`", op.tool);
        }
    }
    owned.insert(surface.surface.clone(), Arc::new(surface));
    drop(reg);
    Ok(())
}

pub fn deregister(plugin: &str) -> Vec<String> {
    let Ok(mut reg) = SURFACES.write() else {
        return Vec::new();
    };
    reg.remove(plugin)
        .into_iter()
        .flat_map(BTreeMap::into_values)
        .flat_map(|s| s.ops.iter().map(|o| o.tool.clone()).collect::<Vec<_>>())
        .collect()
}

pub fn is_surface_tool(tool: &str) -> bool {
    SURFACES.read().is_ok_and(|reg| {
        reg.values()
            .flat_map(|s| s.values())
            .any(|s| s.ops.iter().any(|o| o.tool == tool))
    })
}

fn lookup(plugin: &str, tool: &str) -> Result<(Arc<ApiSurface>, usize)> {
    lookup_in(plugin, None, tool)
}

fn lookup_in(plugin: &str, surface: Option<&str>, tool: &str) -> Result<(Arc<ApiSurface>, usize)> {
    let reg = SURFACES
        .read()
        .map_err(|_| anyhow!("surface registry poisoned"))?;
    reg.get(plugin)
        .into_iter()
        .flat_map(|s| s.values())
        .filter(|s| surface.is_none_or(|name| s.surface == name))
        .find_map(|s| {
            s.ops
                .iter()
                .position(|o| o.tool == tool)
                .map(|i| (Arc::clone(s), i))
        })
        .ok_or_else(|| anyhow!("plugin `{plugin}` has no api-surface tool `{tool}`"))
}

#[must_use]
pub fn required_role(kind: SurfaceKind, op: &ApiOp) -> ToolRole {
    let declared = op.policy.role;
    if kind == SurfaceKind::Openapi && op.method.eq_ignore_ascii_case("GET") {
        return declared;
    }
    if declared == ToolRole::SuperAdmin {
        ToolRole::SuperAdmin
    } else {
        ToolRole::Admin
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RunMode {
    DryRun,
    Confirmed,
    Unconfirmed,
}

fn gate(surface: &ApiSurface, op: &ApiOp, inv: &Invocation, mode: RunMode) -> Result<()> {
    let required = required_role(surface.kind, op).as_str();
    let deny = |reason: String| -> Result<()> {
        Err(Forbidden {
            tool: op.tool.clone(),
            reason,
        }
        .into())
    };
    let refuse = |detail: &str| deny(contract::refusal::reason(&op.tool, detail));
    if inv.system && (required != SYSTEM_ROLE.as_str() || surface.core_planned(op)) {
        return refuse("system callers may only read");
    }
    if !dispatch::tool_roles::satisfies(&inv.caller.role, required) {
        return refuse(&format!("requires role `{required}`"));
    }
    if op.policy.local_only.is_local_only() && !inv.local() {
        return refuse("local callers only");
    }
    if required == "super-admin" && !inv.second_factor() {
        return refuse("requires a verified second factor");
    }
    if surface.core_planned(op) && mode == RunMode::Unconfirmed {
        return deny("requires core confirmation to apply".into());
    }
    Ok(())
}

pub fn authorize_capability(cap: &str, inv: &Invocation) -> Result<()> {
    let deny = |reason: &str| -> Result<()> {
        Err(Forbidden {
            tool: cap.to_owned(),
            reason: reason.to_owned(),
        }
        .into())
    };
    if inv.system
        || !dispatch::tool_roles::satisfies(
            &inv.caller.role,
            contract::roles::RoleName::Admin.as_str(),
        )
    {
        return deny(&contract::refusal::reason(cap, "requires role `admin`"));
    }
    if !inv.reaches.iter().any(|r| r == cap) {
        return deny("not declared in the invoking tool's reaches");
    }
    if inv.dry_run() {
        return deny("refused under dry run");
    }
    Ok(())
}

pub async fn execute(
    plugin: &str,
    tool: &str,
    args: UpstreamJson,
    inv: &Invocation,
) -> Result<Outcome> {
    let (surface, index) = lookup(plugin, tool)?;
    if surface.ops.get(index).is_none_or(|op| op.internal) {
        bail!("plugin `{plugin}` has no api-surface tool `{tool}`");
    }
    let UpstreamJson::Object(args) = args else {
        bail!("{tool}: arguments must be an object");
    };
    run(plugin, &surface, index, args, inv).await
}

#[derive(Debug, Clone, Copy)]
pub struct OpTarget<'a> {
    pub plugin: &'a str,
    pub surface: Option<&'a str>,
    pub op: &'a str,
    pub endpoint: &'a str,
}

pub async fn call(target: OpTarget<'_>, args: UpstreamJson, inv: &Invocation) -> Result<Outcome> {
    let OpTarget {
        plugin,
        surface,
        op,
        endpoint,
    } = target;
    let (found, index) = lookup_in(plugin, surface, op)?;
    let Some(target) = found.ops.get(index) else {
        bail!("plugin `{plugin}` has no api-surface op `{op}`");
    };
    let sensitive =
        found.core_planned(target) || required_role(found.kind, target) == ToolRole::SuperAdmin;
    if sensitive && !inv.reaches.contains(&target.tool) {
        return Err(Forbidden {
            tool: target.tool.clone(),
            reason: "not declared in the invoking tool's reaches".into(),
        }
        .into());
    }
    let UpstreamJson::Object(mut args) = args else {
        bail!("{op}: arguments must be an object");
    };
    contract::plan::refuse_non_canonical_switches(&UpstreamJson::Object(args.clone()))?;
    for reserved in [ENDPOINT_ARG, contract::plan::DRY_RUN_FIELD] {
        if args.contains_key(reserved) {
            bail!("{op}: `{reserved}` is set by core, not the caller");
        }
    }
    args.insert(
        ENDPOINT_ARG.into(),
        UpstreamJson::String(endpoint.to_owned()),
    );
    if inv.apply_confirmed {
        args.insert(
            contract::plan::APPLY_CONFIRMED_FIELD.into(),
            UpstreamJson::Bool(true),
        );
    }
    run(plugin, &found, index, args, inv).await
}

async fn run(
    plugin: &str,
    surface: &ApiSurface,
    index: usize,
    mut args: serde_json::Map<String, UpstreamJson>,
    inv: &Invocation,
) -> Result<Outcome> {
    let Some(op) = surface.ops.get(index) else {
        bail!("plugin `{plugin}` has no api-surface op at {index}");
    };
    let tool = op.tool.as_str();
    let mode = run_mode(&mut args, inv);
    gate(surface, op, inv, mode)?;

    let Some(UpstreamJson::String(endpoint)) = args.remove(ENDPOINT_ARG) else {
        bail!("{tool}: missing `{ENDPOINT_ARG}`")
    };
    db::plugin_tables::validate_segment(ENDPOINT_ARG, &endpoint)?;
    surface.validate_args(op, &UpstreamJson::Object(args.clone()))?;

    let call = ResolvedCall {
        plugin,
        surface,
        op,
        target: resolve_endpoint(plugin, surface, tool, &endpoint)?,
        endpoint,
        args,
    };
    if mode == RunMode::DryRun {
        return call.plan().await;
    }
    call.send().await
}

fn run_mode(args: &mut serde_json::Map<String, UpstreamJson>, inv: &Invocation) -> RunMode {
    let apply_confirmed =
        args.remove(contract::plan::APPLY_CONFIRMED_FIELD) == Some(UpstreamJson::Bool(true));
    let dry_run = inv.dry_run()
        || args.remove(contract::plan::DRY_RUN_FIELD) == Some(UpstreamJson::Bool(true));
    if dry_run {
        RunMode::DryRun
    } else if apply_confirmed {
        RunMode::Confirmed
    } else {
        RunMode::Unconfirmed
    }
}

struct EndpointTarget {
    insecure: bool,
    routes: Vec<Route>,
    columns: BTreeMap<String, String>,
    route_key: String,
    secret_name: Option<String>,
}

fn resolve_endpoint(
    plugin: &str,
    surface: &ApiSurface,
    tool: &str,
    endpoint: &str,
) -> Result<EndpointTarget> {
    let row =
        utils::reactor::off_async_worker(|| endpoint_row(plugin, &surface.endpoint, endpoint))?;
    if row
        .get(EndpointColumn::Enabled.as_str())
        .is_some_and(|v| !truthy(v))
    {
        bail!("{tool}: endpoint `{endpoint}` is disabled");
    }
    Ok(EndpointTarget {
        insecure: row
            .get(EndpointColumn::Insecure.as_str())
            .is_some_and(truthy),
        routes: routes_of(&row, EndpointColumn::Routes.as_str())
            .map_err(|e| anyhow!("{tool}: endpoint `{endpoint}`: {e:#}"))?,
        columns: auth_columns(surface, &row)
            .map_err(|e| anyhow!("{tool}: endpoint `{endpoint}`: {e:#}"))?,
        route_key: format!("{plugin}.{endpoint}"),
        secret_name: surface
            .auth
            .as_ref()
            .map(|auth| secret_for_endpoint(&auth.secret, endpoint)),
    })
}

fn secret_for_endpoint(template: &str, endpoint_id: &str) -> String {
    template.replace("{endpoint}", endpoint_id)
}

struct ResolvedCall<'a> {
    plugin: &'a str,
    surface: &'a ApiSurface,
    op: &'a ApiOp,
    target: EndpointTarget,
    endpoint: String,
    args: serde_json::Map<String, UpstreamJson>,
}

impl ResolvedCall<'_> {
    async fn plan(self) -> Result<Outcome> {
        let target = &self.target;
        if let Some(name) = &target.secret_name {
            let op = SecretOp::Exists { name: name.clone() };
            if !utils::reactor::off_async_worker(|| secret_op(self.plugin, &op))?.found {
                bail!("no secret named '{name}'");
            }
        }
        let base =
            utils::route::resolve_reachable(&target.route_key, &target.routes, |_| async { true })
                .await?;
        let secret = target.secret_name.as_ref().map(|_| REDACTED);
        let shown = target
            .columns
            .iter()
            .map(|(k, v)| {
                let v = if self.surface.is_public_column(k) {
                    v.as_str()
                } else {
                    REDACTED
                };
                (k.clone(), v.to_owned())
            })
            .collect();
        let req = self.surface.build_request_with(
            self.op,
            &base,
            &self.args,
            openapi::surface::RequestCredentials {
                secret,
                columns: &shown,
            },
        )?;
        Ok(Outcome::Plan(plan(req, self.endpoint, &base)))
    }

    async fn send(self) -> Result<Outcome> {
        let target = &self.target;
        let tool = self.op.tool.as_str();
        let secret = match &target.secret_name {
            Some(name) => {
                let op = SecretOp::Get { name: name.clone() };
                let value = utils::reactor::off_async_worker(|| secret_op(self.plugin, &op))?.value;
                Some(value.ok_or_else(|| anyhow!("no secret named '{name}'"))?)
            }
            None => None,
        };
        let insecure = target.insecure;
        let base =
            utils::route::resolve_reachable(&target.route_key, &target.routes, |url| async move {
                net::route_probe::probe_http(&url, insecure).await
            })
            .await?;
        let req = self.surface.build_request_with(
            self.op,
            &base,
            &self.args,
            openapi::surface::RequestCredentials {
                secret: secret.as_deref(),
                columns: &target.columns,
            },
        )?;
        let resp = net::http::shared()
            .raw_request(net::http::RawRequest {
                method: req.method,
                url: req.url,
                headers: req.headers,
                body: req.body,
                timeout_ms: None,
                insecure,
                ..Default::default()
            })
            .map_err(|e| anyhow!("{tool}: {e}"))?
            .send_raw()
            .await
            .map_err(|e| anyhow!("{tool}: {e}"))?;
        if !(200..300).contains(&resp.status) {
            return Err(UpstreamError {
                tool: self.op.tool.clone(),
                status: resp.status,
                body: scrub_body(&resp.body, secret.as_deref()),
            }
            .into());
        }
        self.surface
            .decode_response(self.op, &resp.body)
            .map(Outcome::Response)
    }
}

fn endpoint_row(plugin: &str, binding: &EndpointBinding, endpoint: &str) -> Result<DbRow> {
    let op = DbOp::Get {
        namespace: if binding.table == SHARED_ENDPOINTS {
            String::new()
        } else {
            plugin.to_owned()
        },
        table: binding.table.clone(),
        key_col: binding.key.clone(),
        key: endpoint.to_owned(),
    };
    db::pool::Db::process()
        .write(|conn| db::plugin_db_policy::exec_db_op_policed(conn, &op, plugin))?
        .rows
        .into_iter()
        .next()
        .ok_or_else(|| anyhow!("plugin `{plugin}` has no endpoint `{endpoint}`"))
}

fn auth_columns(surface: &ApiSurface, row: &DbRow) -> Result<BTreeMap<String, String>> {
    surface
        .auth_columns()?
        .into_iter()
        .map(|col| {
            let direct = match row.get(col).or_else(|| row.get(shared_column(col))) {
                Some(DbValue::Text(t)) => Some(t.clone()),
                Some(DbValue::Int(i)) => Some(i.to_string()),
                Some(_) | None => None,
            };
            let Some(value) = direct.or_else(|| shared_config_field(row, col)) else {
                bail!("no `{col}` column");
            };
            Ok((col.to_owned(), value))
        })
        .collect()
}

fn shared_column(field: &str) -> &str {
    match field {
        "token_id" => "auth_principal",
        other => other,
    }
}

fn shared_config_field(row: &DbRow, field: &str) -> Option<String> {
    if scrub::is_sensitive_key(field) {
        return None;
    }
    let Some(DbValue::Text(cfg)) = row.get("config") else {
        return None;
    };
    match serde_json::from_str::<UpstreamJson>(cfg).ok()?.get(field)? {
        UpstreamJson::String(s) => Some(s.clone()),
        UpstreamJson::Number(n) => Some(n.to_string()),
        UpstreamJson::Null
        | UpstreamJson::Bool(_)
        | UpstreamJson::Array(_)
        | UpstreamJson::Object(_) => None,
    }
}

fn truthy(v: &DbValue) -> bool {
    match v {
        DbValue::Int(i) => *i != 0,
        DbValue::Bool(b) => *b,
        DbValue::Text(t) => matches!(t.as_str(), "1" | "true"),
        DbValue::Null | DbValue::Real(_) | DbValue::Blob(_) => false,
    }
}

fn routes_of(row: &DbRow, column: &str) -> Result<Vec<Route>> {
    match row.get(column) {
        Some(DbValue::Text(t)) => {
            serde_json::from_str(t).context("routes column is not a route list")
        }
        _ => bail!("no `{column}` routes column"),
    }
}

fn secret_op(plugin: &str, op: &SecretOp) -> Result<plugin_abi::SecretReply> {
    secrets::exec_secret_op_pooled(&secrets::Principal::Plugin(plugin.to_owned()), op)
}

fn plan(req: openapi::surface::BuiltRequest, endpoint: String, base: &str) -> Plan {
    let (url, query) = match req.url.split_once('?') {
        Some((u, q)) => (u.to_owned(), parse_query(q)),
        None => (req.url.clone(), Vec::new()),
    };
    let body = if req.body.is_empty() {
        UpstreamJson::Null
    } else {
        serde_json::from_slice(&req.body).unwrap_or_else(|_| {
            UpstreamJson::String(String::from_utf8_lossy(&req.body).into_owned())
        })
    };
    Plan {
        method: req.method,
        url: strip_userinfo(&url),
        query,
        body: scrub::redact_json(body),
        endpoint,
        route: strip_userinfo(base),
    }
}

fn parse_query(q: &str) -> Vec<(String, String)> {
    q.split('&')
        .filter(|p| !p.is_empty())
        .map(|p| {
            let (k, v) = p.split_once('=').unwrap_or((p, ""));
            let decode = |s: &str| utils::url::decode(s).unwrap_or_else(|_| s.to_owned());
            (decode(k), decode(v))
        })
        .collect()
}

fn strip_userinfo(url: &str) -> String {
    let Some((scheme, rest)) = url.split_once("://") else {
        return url.to_owned();
    };
    let authority_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = rest.get(..authority_end).unwrap_or(rest);
    authority.rfind('@').map_or_else(
        || url.to_owned(),
        |at| {
            format!(
                "{scheme}://{REDACTED}@{}",
                rest.get(at + 1..).unwrap_or_default()
            )
        },
    )
}

fn scrub_body(body: &[u8], secret: Option<&str>) -> String {
    let secrets: Vec<&str> = secret.into_iter().collect();
    let text = scrub::redact_values(&String::from_utf8_lossy(body), &secrets);
    let text = serde_json::from_str::<UpstreamJson>(&text).map_or_else(
        |_| scrub::scrub_line(&text).into_owned(),
        |v| scrub::redact_json(v).to_string(),
    );
    match text.char_indices().nth(MAX_ERROR_BODY) {
        Some((i, _)) => format!("{}…", text.get(..i).unwrap_or_default()),
        None => text,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use wiremock::matchers::{header, method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    fn caller(role: &str, can_mutate: bool) -> CallerIdentity {
        CallerIdentity {
            user_id: "u".into(),
            username: "u".into(),
            role: role.into(),
            can_mutate,
            tool_domain: None,
        }
    }

    fn ctx(caller: &CallerIdentity, gates: VerbGates) -> ToolCtx {
        use contract::config::{Config, Model};
        let mut ctx = ToolCtx::new(Arc::new(Config {
            lmstudio_url: String::new(),
            ollama_url: String::new(),
            default_model: Model::LMStudio {
                id: String::new(),
                url: String::new(),
            },
            app_dir: "/tmp".into(),
            memory_root: "/tmp".into(),
            db_path: "/tmp/test.db".into(),
            ports: contract::config::Ports::default(),
            env: contract::config::OrcaEnv::default(),
            dev_mode: contract::config::DevMode::Off,
        }));
        ctx.set_verified_caller(Some(caller.clone()));
        ctx.set_dry_run(gates.has(VerbGate::DryRun));
        ctx.set_local_transport(gates.has(VerbGate::Local));
        ctx.set_second_factor(gates.has(VerbGate::SecondFactor));
        ctx
    }

    fn inv(caller: &CallerIdentity, dry_run: bool) -> Invocation {
        Invocation::from_ctx(&ctx(caller, VerbGates::NONE.dry_run(dry_run).local(true))).unwrap()
    }

    fn reached(caller: &CallerIdentity) -> Invocation {
        let mut i = inv(caller, true);
        i.reaches = vec!["callp.create".into()];
        i
    }

    fn op(method: &str, role: &str, data_mutation: bool) -> ApiOp {
        serde_json::from_value(json!({
            "tool": "p.t",
            "method": method,
            "path": "/",
            "policy": {"role": role, "data_mutation": data_mutation, "core_planned": false, "local_only": false}
        }))
        .unwrap()
    }

    fn surface(plugin: &str, secret_ref: &str) -> ApiSurface {
        ApiSurface::parse(
            &json!({
                "format": openapi::surface::FORMAT,
                "surface": "main",
                "kind": "openapi",
                "base": {"api_root": "/api"},
                "auth": {
                    "scheme": "header",
                    "header": "Authorization",
                    "template": "Bearer {secret}",
                    "secret": secret_ref
                },
                "response": {"envelope": "data"},
                "ops": [
                    {
                        "tool": format!("{plugin}.item"),
                        "method": "GET",
                        "path": "/items/{id}",
                        "params": [{"name": "id", "in": "path", "schema": {"type": "integer"}}],
                        "policy": {"role": "read", "core_planned": false, "data_mutation": false, "local_only": false}
                    },
                    {
                        "tool": format!("{plugin}.create"),
                        "method": "POST",
                        "path": "/items",
                        "params": [
                            {"name": "name", "in": "body", "required": true},
                            {"name": "password", "in": "body"}
                        ],
                        "policy": {"role": "read", "data_mutation": true, "core_planned": false, "local_only": false}
                    }
                ]
            })
            .to_string(),
        )
        .unwrap()
    }

    fn seed(plugin: &str, server: &MockServer, secret_value: &str) {
        let port = server.address().port();
        let routes =
            json!([{"kind": "lan_v4", "scheme": "http", "value": "127.0.0.1", "port": port}])
                .to_string();
        db::pool::Db::process().write(|conn| {
            conn.execute(
                "INSERT INTO endpoints (id, provider, name, routes, enabled) VALUES (?1, ?2, 'main', ?3, 1)",
                [plugin, plugin, routes.as_str()],
            )?;
            conn.execute(
                "INSERT INTO endpoints (id, provider, name, routes, enabled) VALUES ('x-other', 'other', 'main', '[]', 1)",
                [],
            )?;
            let name = format!("{plugin}.main.token");
            secrets::upsert(conn, &name, "inline", "", None)?;
            secrets::write_inline_value(conn, &name, secret_value)?;
            secrets::upsert(conn, "other.main.token", "inline", "", None)?;
            secrets::write_inline_value(conn, "other.main.token", "foreign")?;
            Ok(())
        })
        .unwrap();
    }

    async fn in_temp_db<F: Future>(f: F) -> F::Output {
        let dir = tempfile::tempdir().unwrap();
        db::with_db_path(dir.path().join("orca.db"), f).await
    }

    #[test]
    fn floor_forces_admin_on_writes_and_non_openapi_reads() {
        let k = SurfaceKind::Openapi;
        assert_eq!(required_role(k, &op("GET", "read", false)), ToolRole::Read);
        assert_eq!(
            required_role(k, &op("get", ToolRole::Admin.as_str(), false)),
            ToolRole::Admin
        );
        assert_eq!(required_role(k, &op("POST", "read", true)), ToolRole::Admin);
        assert_eq!(
            required_role(k, &op("PUT", "super-admin", true)),
            ToolRole::SuperAdmin
        );
        assert_eq!(
            required_role(SurfaceKind::Graphql, &op("POST", "read", false)),
            ToolRole::Admin
        );
    }

    #[test]
    fn gate_denies_by_default_for_flagged_ops() {
        let s = surface("g", "g.{endpoint}.token");
        let admin = caller(ToolRole::Admin.as_str(), false);
        let mut gated = op("POST", ToolRole::Admin.as_str(), false);
        gated.policy.core_planned = true;
        assert!(gate(&s, &gated, &inv(&admin, false), RunMode::DryRun).is_ok());
        assert!(gate(&s, &gated, &inv(&admin, false), RunMode::Unconfirmed).is_err());
        assert!(gate(&s, &gated, &inv(&admin, false), RunMode::Confirmed).is_ok());

        let mut local = op("GET", "read", false);
        local.policy.local_only = openapi::surface::Reach::LocalOnly;
        let remote = Invocation::from_ctx(&ctx(&admin, VerbGates::NONE)).unwrap();
        assert!(gate(&s, &local, &remote, RunMode::Unconfirmed).is_err());
        assert!(gate(&s, &local, &inv(&admin, false), RunMode::Unconfirmed).is_ok());

        let sensitive = op("POST", "super-admin", false);
        let root = caller("super-admin", false);
        assert!(gate(&s, &sensitive, &inv(&root, true), RunMode::DryRun).is_err());
        let verified = Invocation::from_ctx(&ctx(
            &root,
            VerbGates::NONE
                .dry_run(true)
                .local(true)
                .second_factor(true),
        ))
        .unwrap();
        assert!(gate(&s, &sensitive, &verified, RunMode::DryRun).is_ok());
        let admin_2fa = Invocation::from_ctx(&ctx(
            &admin,
            VerbGates::NONE
                .dry_run(true)
                .local(true)
                .second_factor(true),
        ))
        .unwrap();
        assert!(gate(&s, &sensitive, &admin_2fa, RunMode::DryRun).is_err());
    }

    #[test]
    fn local_only_and_role_refusals_look_the_same_to_a_remote_caller() {
        let s = surface("g", "g.{endpoint}.token");
        let admin = caller(ToolRole::Admin.as_str(), false);
        let remote = Invocation::from_ctx(&ctx(&admin, VerbGates::NONE)).unwrap();
        let mut local = op("GET", "read", false);
        local.policy.local_only = openapi::surface::Reach::LocalOnly;
        let above = op("POST", "super-admin", false);
        let shape = |op: &ApiOp| {
            let msg = gate(&s, op, &remote, RunMode::Unconfirmed)
                .unwrap_err()
                .to_string();
            msg.split(" (ref ").next().unwrap().to_owned()
        };
        assert_eq!(shape(&local), shape(&above));
        assert!(!shape(&local).contains("local"));
    }

    #[test]
    fn system_caller_may_only_read() {
        let s = surface("g", "g.{endpoint}.token");
        let sys = Invocation::system();
        assert!(sys.is_system());
        assert!(gate(&s, &op("GET", "read", false), &sys, RunMode::Unconfirmed).is_ok());
        assert!(
            gate(
                &s,
                &op("GET", ToolRole::Admin.as_str(), false),
                &sys,
                RunMode::Unconfirmed
            )
            .is_err()
        );
        assert!(
            gate(
                &s,
                &op("GET", "super-admin", false),
                &sys,
                RunMode::Unconfirmed
            )
            .is_err()
        );
        let mut gated_read = op("GET", "read", false);
        gated_read.policy.core_planned = true;
        assert!(gate(&s, &gated_read, &sys, RunMode::Confirmed).is_err());
        assert!(gate(&s, &gated_read, &sys, RunMode::DryRun).is_err());
        for method in ["POST", "PUT", "DELETE"] {
            assert!(gate(&s, &op(method, "read", true), &sys, RunMode::Confirmed).is_err());
        }
        let reached = Invocation::system().with_reaches(&["vm.exec".to_owned()]);
        assert!(authorize_capability("vm.exec", &reached).is_err());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn system_caller_api_call_refused_on_writes() {
        register("sysc", surface("sysc", "sysc.{endpoint}.token")).unwrap();
        let sys = Invocation::system().with_reaches(&["sysc.create".to_owned()]);
        let err = call(
            OpTarget {
                plugin: "sysc",
                surface: None,
                op: "sysc.create",
                endpoint: "main",
            },
            json!({"name": "n"}),
            &sys,
        )
        .await
        .unwrap_err();
        assert!(err.downcast_ref::<Forbidden>().is_some(), "{err}");
        deregister("sysc");
    }

    #[test]
    fn writes_are_gated_whatever_the_table_says() {
        let s = surface("g", "g.{endpoint}.token");
        let admin = caller(ToolRole::Admin.as_str(), false);
        for method in ["POST", "PUT", "DELETE", "PATCH"] {
            let write = op(method, ToolRole::Admin.as_str(), false);
            assert!(!write.policy.core_planned);
            assert!(gate(&s, &write, &inv(&admin, false), RunMode::Unconfirmed).is_err());
            assert!(gate(&s, &write, &inv(&admin, false), RunMode::Confirmed).is_ok());
        }
        assert!(
            gate(
                &s,
                &op("GET", ToolRole::Admin.as_str(), false),
                &inv(&admin, false),
                RunMode::Unconfirmed
            )
            .is_ok()
        );
        let mut g = s;
        g.kind = SurfaceKind::Graphql;
        let mut mutation = op("POST", ToolRole::Admin.as_str(), false);
        mutation.path = "mutation M { x }".into();
        assert!(gate(&g, &mutation, &inv(&admin, false), RunMode::Unconfirmed).is_err());
        mutation.path = "fragment F on X { y } mutation M { x }".into();
        assert!(gate(&g, &mutation, &inv(&admin, false), RunMode::Unconfirmed).is_err());
        let mut query = op("POST", ToolRole::Admin.as_str(), false);
        query.path = "query Q { x }".into();
        assert!(gate(&g, &query, &inv(&admin, false), RunMode::Unconfirmed).is_ok());
    }

    #[test]
    fn invocation_requires_verified_caller_and_defaults_closed() {
        let mut bare = ctx(
            &caller(ToolRole::Admin.as_str(), false),
            VerbGates::NONE.local(true).second_factor(true),
        );
        bare.set_verified_caller(None);
        assert!(Invocation::from_ctx(&bare).is_err());
        let mut fresh = ctx(&caller(ToolRole::Admin.as_str(), false), VerbGates::NONE);
        fresh.set_local_transport(false);
        let inv = Invocation::from_ctx(&fresh).unwrap();
        assert!(!inv.local() && !inv.second_factor());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn args_cannot_grant_local_or_second_factor() {
        let mut s = surface("spoof", "spoof.{endpoint}.token");
        s.ops[0].policy.local_only = openapi::surface::Reach::LocalOnly;
        s.ops[1].policy.role = ToolRole::SuperAdmin;
        register("spoof", s).unwrap();
        let root = caller("super-admin", false);
        let remote = Invocation::from_ctx(&ctx(&root, VerbGates::NONE.dry_run(true))).unwrap();
        for (tool, extra) in [
            (
                "spoof.item",
                json!({"endpoint": "main", "id": 1, "local": true, "localTransport": true}),
            ),
            (
                "spoof.create",
                json!({"endpoint": "main", "name": "n", "secondFactor": true, "second_factor": true}),
            ),
        ] {
            let err = execute("spoof", tool, extra, &remote).await.unwrap_err();
            assert!(err.downcast_ref::<Forbidden>().is_some(), "{tool}: {err}");
        }
        deregister("spoof");
    }

    #[test]
    fn register_rejects_foreign_and_duplicate_tools() {
        let s = surface("regp", "regp.{endpoint}.token");
        assert!(register("other", s.clone()).is_err());
        register("regp", s.clone()).unwrap();
        register("regp", s.clone()).unwrap();
        let mut second = s.clone();
        second.surface = "second".into();
        assert!(register("regp", second).is_err());
        let mut dup = s;
        dup.surface = "dup".into();
        dup.ops.push(dup.ops[0].clone());
        assert!(register("regp", dup).is_err());
        let mut removed = deregister("regp");
        removed.sort();
        assert_eq!(removed, vec!["regp.create", "regp.item"]);
        assert!(deregister("regp").is_empty());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn executes_end_to_end_against_upstream() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/api/items/5"))
            .and(header("Authorization", "Bearer s3cr3t"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"data": {"id": 5}})))
            .mount(&server)
            .await;
        register("e2e", surface("e2e", "e2e.{endpoint}.token")).unwrap();
        let out = in_temp_db(async {
            seed("e2e", &server, "s3cr3t");
            execute(
                "e2e",
                "e2e.item",
                json!({"endpoint": "main", "id": 5}),
                &inv(&caller("read", false), false),
            )
            .await
        })
        .await
        .unwrap();
        assert_eq!(out, Outcome::Response(json!({"id": 5})));
        deregister("e2e");
    }

    fn column_auth(plugin: &str, scheme: &str) -> ApiSurface {
        column_auth_with(plugin, scheme, json!([]))
    }

    fn column_auth_with(plugin: &str, scheme: &str, public: UpstreamJson) -> ApiSurface {
        let mut s = surface(plugin, &format!("{plugin}.{{endpoint}}.token"));
        let mut value = serde_json::to_value(&s).unwrap();
        value["auth"]["scheme"] = json!(scheme);
        value["auth"]["template"] = json!("Tok={endpoint.provider}={secret}");
        value["endpoint"]["columns"] = json!(["provider"]);
        value["endpoint"]["public_columns"] = public;
        s = ApiSurface::parse(&value.to_string()).unwrap();
        s
    }

    fn token_id_surface() -> ApiSurface {
        let mut value = serde_json::to_value(column_auth("tokp", "header")).unwrap();
        value["auth"]["template"] = json!("PVEAPIToken={endpoint.token_id}={secret}");
        value["endpoint"]["columns"] = json!(["token_id"]);
        ApiSurface::parse(&value.to_string()).unwrap()
    }

    #[test]
    fn shared_row_auth_principal_satisfies_token_id() {
        let row = DbRow::from([(
            "auth_principal".to_owned(),
            DbValue::Text("root@pam!orca".into()),
        )]);
        let cols = auth_columns(&token_id_surface(), &row).unwrap();
        assert_eq!(
            cols.get("token_id").map(String::as_str),
            Some("root@pam!orca")
        );
    }

    #[test]
    fn literal_column_wins_over_shared_mapping() {
        let row = DbRow::from([
            ("token_id".to_owned(), DbValue::Text("lit".into())),
            ("auth_principal".to_owned(), DbValue::Text("shared".into())),
        ]);
        let cols = auth_columns(&token_id_surface(), &row).unwrap();
        assert_eq!(cols.get("token_id").map(String::as_str), Some("lit"));
    }

    #[test]
    fn unmapped_auth_column_resolves_from_shared_config() {
        let mut value = serde_json::to_value(column_auth("cfgp", "header")).unwrap();
        value["auth"]["template"] = json!("Realm={endpoint.realm}={secret}");
        value["endpoint"]["columns"] = json!(["realm"]);
        let surface = ApiSurface::parse(&value.to_string()).unwrap();
        let row = DbRow::from([(
            "config".to_owned(),
            DbValue::Text(json!({"realm": "pve"}).to_string()),
        )]);
        let cols = auth_columns(&surface, &row).unwrap();
        assert_eq!(cols.get("realm").map(String::as_str), Some("pve"));
    }

    #[test]
    fn secret_auth_column_is_not_resolved_from_shared_config() {
        let mut value = serde_json::to_value(column_auth("cfgs", "header")).unwrap();
        value["auth"]["template"] = json!("Tok={endpoint.token}={secret}");
        value["endpoint"]["columns"] = json!(["token"]);
        let err = format!("{:#}", ApiSurface::parse(&value.to_string()).unwrap_err());
        assert!(err.contains("`token`"), "{err}");
        assert!(err.contains("secret-bearing"), "{err}");
        let mut surface = ApiSurface::parse(
            &serde_json::to_value(column_auth("cfgs", "header"))
                .unwrap()
                .to_string(),
        )
        .unwrap();
        surface.endpoint.columns = vec!["token".into()];
        surface.auth.as_mut().unwrap().template = "Tok={endpoint.token}={secret}".into();
        let row = DbRow::from([(
            "config".to_owned(),
            DbValue::Text(json!({"token": "leaked"}).to_string()),
        )]);
        let err = format!("{:#}", auth_columns(&surface, &row).unwrap_err());
        assert!(err.contains("`token`"), "{err}");
        assert!(err.contains("secret-bearing"), "{err}");
    }

    #[test]
    fn missing_non_secret_auth_column_names_the_column() {
        let mut value = serde_json::to_value(column_auth("rlmp", "header")).unwrap();
        value["auth"]["template"] = json!("Tok={endpoint.realm}={secret}");
        value["endpoint"]["columns"] = json!(["realm"]);
        let surface = ApiSurface::parse(&value.to_string()).unwrap();
        let err = format!("{:#}", auth_columns(&surface, &DbRow::new()).unwrap_err());
        assert!(err.contains("no `realm` column"), "{err}");
        assert!(!err.contains("secret-bearing"), "{err}");
    }

    #[test]
    fn missing_auth_column_names_the_column() {
        let err = auth_columns(&token_id_surface(), &DbRow::new()).unwrap_err();
        let wrapped = anyhow!("tokp.item: endpoint `main`: {err:#}");
        assert!(format!("{wrapped:#}").contains("no `token_id` column"));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn auth_template_uses_endpoint_row_column() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/api/items/5"))
            .and(header("Authorization", "Tok=colp=s3cr3t"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"data": {"id": 5}})))
            .mount(&server)
            .await;
        register("colp", column_auth("colp", "header")).unwrap();
        let out = in_temp_db(async {
            seed("colp", &server, "s3cr3t");
            execute(
                "colp",
                "colp.item",
                json!({"endpoint": "main", "id": 5}),
                &inv(&caller("read", false), false),
            )
            .await
        })
        .await
        .unwrap();
        assert_eq!(out, Outcome::Response(json!({"id": 5})));
        deregister("colp");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn dry_run_plan_redacts_secret_and_private_columns() {
        for (plugin, public, shown) in [
            ("colq", json!([]), false),
            ("colp2", json!(["provider"]), true),
        ] {
            let server = MockServer::start().await;
            register(plugin, column_auth_with(plugin, "query", public)).unwrap();
            let out = in_temp_db(async {
                seed(plugin, &server, "s3cr3t");
                execute(
                    plugin,
                    &format!("{plugin}.item"),
                    json!({"endpoint": "main", "id": 5}),
                    &inv(&caller("read", false), true),
                )
                .await
            })
            .await
            .unwrap();
            let Outcome::Plan(plan) = out else {
                panic!("expected plan")
            };
            let text = serde_json::to_string(&plan).unwrap();
            assert!(!text.contains("s3cr3t"), "{text}");
            assert_eq!(text.contains(plugin), shown, "{text}");
            assert!(server.received_requests().await.unwrap().is_empty());
            deregister(plugin);
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn upstream_error_carries_status_and_scrubbed_body() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/api/items/1"))
            .respond_with(
                ResponseTemplate::new(403)
                    .set_body_json(json!({"error": "bad key s3cr3t", "token": "abc"})),
            )
            .mount(&server)
            .await;
        register("uperr", surface("uperr", "uperr.{endpoint}.token")).unwrap();
        let err = in_temp_db(async {
            seed("uperr", &server, "s3cr3t");
            execute(
                "uperr",
                "uperr.item",
                json!({"endpoint": "main", "id": 1}),
                &inv(&caller(ToolRole::Admin.as_str(), false), false),
            )
            .await
        })
        .await
        .unwrap_err();
        let up = err.downcast_ref::<UpstreamError>().unwrap();
        assert_eq!(up.status, 403);
        assert!(
            !up.body.contains("s3cr3t") && !up.body.contains("abc"),
            "{}",
            up.body
        );
        deregister("uperr");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn dry_run_plans_without_sending() {
        let server = MockServer::start().await;
        register("dry", surface("dry", "dry.{endpoint}.token")).unwrap();
        let out = in_temp_db(async {
            seed("dry", &server, "s3cr3t");
            execute(
                "dry",
                "dry.create",
                json!({"endpoint": "main", "name": "n", "password": "pw"}),
                &inv(&caller(ToolRole::Admin.as_str(), false), true),
            )
            .await
        })
        .await
        .unwrap();
        let Outcome::Plan(plan) = out else {
            panic!("expected plan")
        };
        assert_eq!(plan.method, "POST");
        assert!(plan.url.ends_with("/api/items"));
        assert_eq!(plan.endpoint, "main");
        assert_eq!(plan.body["name"], json!("n"));
        assert_ne!(plan.body["password"], json!("pw"));
        assert!(!serde_json::to_string(&plan).unwrap().contains("s3cr3t"));
        assert!(server.received_requests().await.unwrap().is_empty());
        deregister("dry");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn floor_denies_before_any_work() {
        let server = MockServer::start().await;
        register("deny", surface("deny", "deny.{endpoint}.token")).unwrap();
        let res = in_temp_db(async {
            seed("deny", &server, "s3cr3t");
            let write = execute(
                "deny",
                "deny.create",
                json!({"endpoint": "main", "name": "n"}),
                &inv(&caller("read", false), true),
            )
            .await;
            let mutate = execute(
                "deny",
                "deny.create",
                json!({"endpoint": "main", "name": "n"}),
                &inv(&caller("member", true), true),
            )
            .await;
            let read_mutate = execute(
                "deny",
                "deny.create",
                json!({"endpoint": "main", "name": "n"}),
                &inv(&caller("read", true), false),
            )
            .await;
            (write, mutate, read_mutate)
        })
        .await;
        assert!(res.0.unwrap_err().downcast_ref::<Forbidden>().is_some());
        assert!(res.1.unwrap_err().downcast_ref::<Forbidden>().is_some());
        assert!(res.2.unwrap_err().downcast_ref::<Forbidden>().is_some());
        assert!(server.received_requests().await.unwrap().is_empty());
        deregister("deny");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn foreign_secret_and_endpoint_are_refused() {
        let server = MockServer::start().await;
        register("own", surface("own", "other.{endpoint}.token")).unwrap();
        let res = in_temp_db(async {
            seed("own", &server, "s3cr3t");
            let secret = execute(
                "own",
                "own.item",
                json!({"endpoint": "main", "id": 1}),
                &inv(&caller(ToolRole::Admin.as_str(), false), false),
            )
            .await;
            let endpoint = execute(
                "own",
                "own.item",
                json!({"endpoint": "missing", "id": 1}),
                &inv(&caller(ToolRole::Admin.as_str(), false), false),
            )
            .await;
            let planned = execute(
                "own",
                "own.item",
                json!({"endpoint": "main", "id": 1}),
                &inv(&caller(ToolRole::Admin.as_str(), false), true),
            )
            .await;
            let bad_name = execute(
                "own",
                "own.item",
                json!({"endpoint": "../x", "id": 1}),
                &inv(&caller(ToolRole::Admin.as_str(), false), true),
            )
            .await;
            (secret, endpoint, planned, bad_name)
        })
        .await;
        assert!(
            res.2
                .unwrap_err()
                .downcast_ref::<secrets::SecretAccessDenied>()
                .is_some()
        );
        assert!(res.3.is_err());
        assert!(
            res.0
                .unwrap_err()
                .downcast_ref::<secrets::SecretAccessDenied>()
                .is_some()
        );
        assert!(
            res.1
                .unwrap_err()
                .to_string()
                .contains("no endpoint `missing`")
        );
        assert!(server.received_requests().await.unwrap().is_empty());
        deregister("own");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn rejects_missing_endpoint_and_unknown_args() {
        register("args", surface("args", "args.{endpoint}.token")).unwrap();
        let c = caller(ToolRole::Admin.as_str(), false);
        let missing = execute("args", "args.item", json!({"id": 1}), &inv(&c, true)).await;
        assert!(
            missing
                .unwrap_err()
                .to_string()
                .contains("missing `endpoint`")
        );
        let unknown = execute(
            "args",
            "args.item",
            json!({"endpoint": "main", "id": 1, "x": 1}),
            &inv(&c, true),
        )
        .await;
        assert!(
            unknown
                .unwrap_err()
                .to_string()
                .contains("unexpected property `x`")
        );
        deregister("args");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn call_executes_end_to_end() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/api/items/7"))
            .and(header("Authorization", "Bearer k"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"data": {"id": 7}})))
            .mount(&server)
            .await;
        register("callok", surface("callok", "callok.{endpoint}.token")).unwrap();
        let out = in_temp_db(async {
            seed("callok", &server, "k");
            call(
                OpTarget {
                    plugin: "callok",
                    surface: Some("main"),
                    op: "callok.item",
                    endpoint: "main",
                },
                json!({"id": 7}),
                &inv(&caller("read", false), false),
            )
            .await
        })
        .await
        .unwrap();
        assert_eq!(out, Outcome::Response(json!({"id": 7})));
        deregister("callok");
    }

    fn gatep_target(op: &str) -> OpTarget<'_> {
        OpTarget {
            plugin: "gatep",
            surface: None,
            op,
            endpoint: "main",
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn call_runs_gated_ops_only_under_a_confirmed_gated_outer_tool() {
        let mut s = surface("gatep", "gatep.{endpoint}.token");
        s.ops[1].policy.core_planned = true;
        register("gatep", s).unwrap();
        let admin = caller(ToolRole::Admin.as_str(), false);
        let args = || json!({"name": "n"});
        let executing = json!({"applyConfirmed": true});
        let reach = vec!["gatep.create".to_owned()];

        let plain = inv(&admin, false).for_plugin_invoke(
            false,
            ToolRole::Admin.as_str(),
            &reach,
            &executing,
        );
        let err = call(gatep_target("gatep.create"), args(), &plain)
            .await
            .unwrap_err();
        assert!(err.downcast_ref::<Forbidden>().is_some(), "{err}");

        let unconfirmed = inv(&admin, false).for_plugin_invoke(true, "admin", &reach, &json!({}));
        let err = call(gatep_target("gatep.create"), args(), &unconfirmed)
            .await
            .unwrap_err();
        assert!(err.downcast_ref::<Forbidden>().is_some(), "{err}");

        let confirmed = inv(&admin, false).for_plugin_invoke(
            true,
            ToolRole::Admin.as_str(),
            &reach,
            &executing,
        );
        let err = call(gatep_target("gatep.create"), args(), &confirmed)
            .await
            .unwrap_err();
        assert!(err.downcast_ref::<Forbidden>().is_none(), "{err}");

        let dry = inv(&admin, false).for_plugin_invoke(
            true,
            ToolRole::Admin.as_str(),
            &reach,
            &json!({"applyConfirmed": true, "dryRun": true}),
        );
        assert!(dry.dry_run() && !dry.apply_confirmed);

        let outside = vec!["gatep.item".to_owned()];
        let unreached = inv(&admin, false).for_plugin_invoke(
            true,
            ToolRole::Admin.as_str(),
            &outside,
            &executing,
        );
        let err = call(gatep_target("gatep.create"), args(), &unreached)
            .await
            .unwrap_err();
        let forbidden = err.downcast_ref::<Forbidden>().expect("forbidden");
        assert!(forbidden.reason.contains("reaches"), "{err}");

        let ungated = call(gatep_target("gatep.item"), json!({"id": 1}), &unreached)
            .await
            .unwrap_err();
        assert!(ungated.downcast_ref::<Forbidden>().is_none(), "{ungated}");
        deregister("gatep");
    }

    #[test]
    fn untargeted_backend_under_an_admin_verb_only_reads() {
        let verb = contract::invocation_scope::testing::verb(
            contract::invocation_scope::VerbCaller {
                user_id: "u".into(),
                username: "u".into(),
                role: ToolRole::Admin.as_str().into(),
                can_mutate: true,
            },
            ToolRole::Admin.as_str(),
            VerbGates::NONE.local(true),
        );
        let s = surface("untg", "untg.{endpoint}.token");
        let untargeted = Invocation::for_backend(&verb, false, &[]);
        assert_eq!(untargeted.caller.role, "read");
        let err = gate(
            &s,
            &op("GET", ToolRole::Admin.as_str(), false),
            &untargeted,
            RunMode::Unconfirmed,
        )
        .unwrap_err();
        assert!(err.downcast_ref::<Forbidden>().is_some(), "{err}");
        gate(
            &s,
            &op("GET", "read", false),
            &untargeted,
            RunMode::Unconfirmed,
        )
        .unwrap();

        let targeted = Invocation::for_backend(&verb, true, &[]);
        assert_eq!(targeted.caller.role, ToolRole::Admin.as_str());
        gate(
            &s,
            &op("GET", ToolRole::Admin.as_str(), false),
            &targeted,
            RunMode::Unconfirmed,
        )
        .unwrap();
    }

    #[test]
    fn second_factor_carries_only_from_a_super_admin_outer_tool() {
        let root = caller("super-admin", false);
        let verified =
            Invocation::from_ctx(&ctx(&root, VerbGates::NONE.local(true).second_factor(true)))
                .unwrap();
        assert!(
            !verified
                .clone()
                .for_plugin_invoke(false, "admin", &[], &json!({}))
                .second_factor()
        );
        assert!(
            !verified
                .clone()
                .for_plugin_invoke(false, "read", &[], &json!({}))
                .second_factor()
        );
        assert!(
            verified
                .for_plugin_invoke(false, "super-admin", &[], &json!({}))
                .second_factor()
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn call_scopes_to_the_plugin_reserves_core_args_and_reaches_internal_ops() {
        let mut s = surface("callp", "callp.{endpoint}.token");
        s.ops[1].internal = true;
        register("callp", s).unwrap();
        let admin = caller(ToolRole::Admin.as_str(), false);
        let tool = execute(
            "callp",
            "callp.create",
            json!({"endpoint": "main", "name": "n"}),
            &reached(&admin),
        )
        .await;
        assert!(
            tool.unwrap_err()
                .to_string()
                .contains("no api-surface tool")
        );
        for reserved in ["endpoint", "applyConfirmed", "dryRun"] {
            let mut args = json!({"name": "n"});
            args[reserved] = json!(true);
            let err = call(
                OpTarget {
                    plugin: "callp",
                    surface: None,
                    op: "callp.create",
                    endpoint: "main",
                },
                args,
                &reached(&admin),
            )
            .await;
            assert!(
                err.unwrap_err().to_string().contains("set by core"),
                "{reserved}"
            );
        }
        assert!(
            call(
                OpTarget {
                    plugin: "other",
                    surface: None,
                    op: "callp.create",
                    endpoint: "main"
                },
                json!({}),
                &reached(&admin)
            )
            .await
            .is_err()
        );
        assert!(
            call(
                OpTarget {
                    plugin: "callp",
                    surface: Some("nope"),
                    op: "callp.create",
                    endpoint: "main"
                },
                json!({}),
                &reached(&admin)
            )
            .await
            .is_err()
        );
        let reader = call(
            OpTarget {
                plugin: "callp",
                surface: None,
                op: "callp.create",
                endpoint: "main",
            },
            json!({"name": "n"}),
            &reached(&caller("read", true)),
        )
        .await;
        assert!(reader.unwrap_err().downcast_ref::<Forbidden>().is_some());
        deregister("callp");
    }

    #[test]
    fn strips_userinfo_and_scrubs_bodies() {
        assert_eq!(
            strip_userinfo("https://u:p@h:1/x?a=b"),
            "https://***@h:1/x?a=b"
        );
        assert_eq!(strip_userinfo("http://h/x@y"), "http://h/x@y");
        assert!(!scrub_body(b"Authorization: Bearer zzz9", None).contains("zzz9"));
        let echoed = format!(
            "k=a%2Fb%3Dc&b={}&u={}",
            utils::encoding::base64_encode(b"a/b=c"),
            utils::encoding::base64url_encode(b"a/b=c")
        );
        let out = scrub_body(echoed.as_bytes(), Some("a/b=c"));
        assert!(!out.contains("a%2Fb%3Dc"), "{out}");
        assert!(
            !out.contains(utils::encoding::base64_encode(b"a/b=c").trim_end_matches('=')),
            "{out}"
        );
        assert!(
            !out.contains(utils::encoding::base64url_encode(b"a/b=c").trim_end_matches('=')),
            "{out}"
        );
        assert_eq!(
            scrub_body(&vec![b'a'; 5000], None).chars().count(),
            MAX_ERROR_BODY + 1
        );
    }

    #[test]
    fn a_chained_ctx_without_a_budget_is_exhausted() {
        let admin = CallerIdentity {
            user_id: "u".into(),
            username: "u".into(),
            role: ToolRole::Admin.as_str().into(),
            can_mutate: false,
            tool_domain: None,
        };
        let mut chained = ctx(&admin, VerbGates::NONE.local(true));
        chained.set_call_chain(vec!["p".into()]);
        let inv = Invocation::from_ctx(&chained).unwrap();
        assert!(inv.call_budget().load(std::sync::atomic::Ordering::SeqCst) >= 64);
        let root = Invocation::from_ctx(&ctx(&admin, VerbGates::NONE.local(true))).unwrap();
        assert_eq!(
            root.call_budget().load(std::sync::atomic::Ordering::SeqCst),
            0
        );
    }

    #[test]
    fn a_backend_hop_carries_the_chain_and_the_used_budget() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let verb = |chain: Vec<String>, budget: Option<Arc<AtomicUsize>>| {
            let v = contract::invocation_scope::testing::verb(
                contract::invocation_scope::VerbCaller {
                    user_id: "u".into(),
                    username: "u".into(),
                    role: ToolRole::Admin.as_str().into(),
                    can_mutate: true,
                },
                ToolRole::Admin.as_str(),
                VerbGates::NONE.core_planned(true),
            );
            contract::invocation_scope::testing::chained(v, chain, budget)
        };
        let budget = Arc::new(AtomicUsize::new(5));
        let hop = Invocation::for_backend(
            &verb(vec!["a".into(), "b".into()], Some(Arc::clone(&budget))),
            true,
            &[],
        );
        assert_eq!(hop.call_chain(), ["a".to_owned(), "b".to_owned()]);
        assert_eq!(hop.call_budget().load(Ordering::SeqCst), 5);
        hop.call_budget().fetch_add(1, Ordering::SeqCst);
        assert_eq!(budget.load(Ordering::SeqCst), 6);

        let root = Invocation::for_backend(&verb(Vec::new(), None), true, &[]);
        assert!(root.call_chain().is_empty());
        assert_eq!(root.call_budget().load(Ordering::SeqCst), 0);
    }
}
