//! Typed endpoints on service instances, and the LLM-provider view derived
//! from them. Every caller that needs "which LLM backends exist" reads
//! [`llm_providers`] rather than re-filtering endpoints itself.

use std::collections::{BTreeSet, HashSet};

use anyhow::{Result, anyhow, bail};
pub use db::service_endpoints::validate_url;
use db::service_endpoints::{self as store, ServiceEndpointRow};
use derive_tool::orca_tool;
use rusqlite::Connection;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use utils::id::Id;

use crate::service_instance::endpoint_db;
use system::system_id::SystemId;

pub const LLM_TAG: &str = "llm";
pub const OPENAI_COMPATIBLE: &str = "openai-compatible";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Endpoint {
    pub id: String,
    pub instance_id: String,
    pub url: String,
    pub protocol: String,
    pub tags: BTreeSet<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[schemars(
        description = "The system that created the endpoint; only it can repoint or delete it fleet-wide."
    )]
    pub origin_system_id: String,
}

impl From<ServiceEndpointRow> for Endpoint {
    fn from(r: ServiceEndpointRow) -> Self {
        Self {
            id: r.id,
            instance_id: r.instance_id,
            url: r.url,
            protocol: r.protocol,
            tags: r.tags.into_iter().collect(),
            label: r.label,
            origin_system_id: r.origin_system_id,
        }
    }
}

impl From<&Endpoint> for ServiceEndpointRow {
    fn from(e: &Endpoint) -> Self {
        Self {
            id: e.id.clone(),
            instance_id: e.instance_id.clone(),
            url: e.url.clone(),
            protocol: e.protocol.clone(),
            tags: e.tags.iter().cloned().collect(),
            label: e.label.clone(),
            origin_system_id: e.origin_system_id.clone(),
        }
    }
}

impl Endpoint {
    #[must_use]
    pub fn is_llm(&self) -> bool {
        self.tags.contains(LLM_TAG) || self.protocol == OPENAI_COMPATIBLE
    }
}

fn is_token(s: &str) -> bool {
    !s.is_empty()
        && s.chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '-' | '_' | '.'))
}

pub fn validate_protocol(raw: &str) -> Result<String> {
    let p = raw.trim().to_ascii_lowercase();
    if !is_token(&p) {
        bail!("endpoint protocol must be a non-empty [a-z0-9-_.] token, got {raw:?}");
    }
    Ok(p)
}

pub fn validate_tags(raw: &[String]) -> Result<BTreeSet<String>> {
    raw.iter()
        .map(|t| {
            let t = t.trim().to_ascii_lowercase();
            if is_token(&t) {
                Ok(t)
            } else {
                Err(anyhow!(
                    "endpoint tag must be a non-empty [a-z0-9-_.] token, got {t:?}"
                ))
            }
        })
        .collect()
}

fn validate_label(raw: Option<&str>) -> Option<String> {
    raw.map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstanceRef {
    pub id: String,
    pub name: String,
    pub host: String,
    pub enabled: bool,
}

pub fn instances() -> Result<Vec<InstanceRef>> {
    let mut out: Vec<InstanceRef> = endpoint_db::list_with_ids()?
        .into_iter()
        .map(|(id, row)| InstanceRef {
            id,
            name: row.name,
            host: row.host,
            enabled: row.enabled,
        })
        .collect();
    out.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(out)
}

/// Resolve an instance by its id or its `<provider>/<instance>` name.
pub fn resolve_instance(key: &str) -> Result<InstanceRef> {
    let key = key.trim();
    instances()?
        .into_iter()
        .find(|i| i.id == key || i.name == key)
        .ok_or_else(|| anyhow!("service instance {key:?} not found"))
}

/// Endpoints whose instance still exists; rows orphaned by a missed cascade are
/// left out.
pub fn list(conn: &Connection, instance_id: Option<&str>) -> Result<Vec<Endpoint>> {
    let live: HashSet<String> = instances()?.into_iter().map(|i| i.id).collect();
    Ok(store::list(conn, instance_id)?
        .into_iter()
        .filter(|e| live.contains(&e.instance_id))
        .map(Endpoint::from)
        .collect())
}

#[derive(Debug, Clone, Copy)]
pub struct NewEndpoint<'a> {
    pub instance: &'a str,
    pub url: &'a str,
    pub protocol: &'a str,
    pub tags: &'a [String],
    pub label: Option<&'a str>,
}

/// A loopback URL is only meaningful on the system it is relative to, so the
/// instance's host must name a known system.
fn require_system_for_loopback(conn: &Connection, url: &str, instance: &InstanceRef) -> Result<()> {
    if store::is_loopback(url) && system::system_id::resolve(conn, &instance.host).is_none() {
        bail!(
            "a loopback url needs instance {:?} to have a host that names a known system",
            instance.name
        );
    }
    Ok(())
}

pub fn create(conn: &Connection, new: NewEndpoint<'_>) -> Result<Endpoint> {
    let origin_system_id = db::config_store::local_system_id(conn);
    if origin_system_id.is_empty() {
        bail!("this system has no id yet; start the orca daemon before adding endpoints");
    }
    let instance = resolve_instance(new.instance)?;
    let url = validate_url(new.url)?;
    require_system_for_loopback(conn, &url, &instance)?;
    let ep = Endpoint {
        id: utils::id::new(),
        instance_id: instance.id,
        url,
        protocol: validate_protocol(new.protocol)?,
        tags: validate_tags(new.tags)?,
        label: validate_label(new.label),
        origin_system_id,
    };
    store::upsert(conn, &(&ep).into())?;
    Ok(ep)
}

#[derive(Debug, Clone, Copy, Default, Serialize)]
pub struct EndpointPatch<'a> {
    pub url: Option<&'a str>,
    pub protocol: Option<&'a str>,
    pub tags: Option<&'a [String]>,
    pub label: Option<&'a str>,
}

impl EndpointPatch<'_> {
    const fn is_empty(&self) -> bool {
        self.is_label_only() && self.label.is_none()
    }

    /// A label is description only, so any member may edit it in place.
    const fn is_label_only(&self) -> bool {
        self.url.is_none() && self.protocol.is_none() && self.tags.is_none()
    }
}

/// The system a change to an endpoint must be applied on.
enum Owner {
    Here,
    Origin(String),
}

fn owner_of(conn: &Connection, origin_system_id: &str) -> Owner {
    if origin_system_id == db::config_store::local_system_id(conn) {
        Owner::Here
    } else {
        Owner::Origin(origin_system_id.to_owned())
    }
}

fn reference(ctx: &contract::ToolCtx) -> String {
    ctx.correlation_id()
        .map_or_else(|| uuid::Uuid::now_v7().to_string(), str::to_owned)
}

fn audit_origin_failure(reference: &str, verb: &str, origin: &str, err: &anyhow::Error) {
    tracing::warn!(
        target: "audit",
        correlation_id = %reference,
        verb,
        origin = %utils::scrub::redact_text(origin),
        detail = %utils::scrub::redact_text(&format!("{err:#}")),
        "origin system did not apply the change"
    );
}

/// Applies `verb` on the endpoint's origin system, which alone may change it.
async fn on_origin<T: serde::de::DeserializeOwned>(
    ctx: &contract::ToolCtx,
    origin: &str,
    verb: &str,
    args: &(impl Serialize + Sync),
) -> Result<T> {
    let out = dispatch::run_on_system(origin, verb, serde_json::to_value(args)?, ctx)
        .await
        .map_err(|e| {
            let reference = reference(ctx);
            audit_origin_failure(&reference, verb, origin, &e);
            anyhow!("the change was refused; nothing was changed (ref {reference})")
        })?;
    Ok(serde_json::from_value(out)?)
}

#[derive(Serialize)]
struct ForwardedUpdate<'a> {
    id: &'a str,
    #[serde(flatten)]
    patch: &'a EndpointPatch<'a>,
}

fn find(conn: &Connection, id: &str) -> Result<Endpoint> {
    Ok(store::get(conn, id)?
        .ok_or_else(|| anyhow!("service endpoint {id:?} not found"))?
        .into())
}

pub async fn update(
    ctx: &contract::ToolCtx,
    id: &str,
    patch: EndpointPatch<'_>,
) -> Result<(Endpoint, Vec<String>)> {
    if patch.is_empty() {
        bail!("no fields to update; pass at least one flag");
    }
    let owner = {
        let conn = db::open_default()?;
        let ep = find(&conn, id)?;
        if patch.is_label_only() {
            Owner::Here
        } else {
            owner_of(&conn, &ep.origin_system_id)
        }
    };
    match owner {
        Owner::Here => update_here(&db::open_default()?, id, patch),
        Owner::Origin(origin) => {
            let args = ForwardedUpdate { id, patch: &patch };
            let out: EndpointUpdateOutput =
                on_origin(ctx, &origin, "service.instance.endpoint.update", &args).await?;
            Ok((out.endpoint, out.applied))
        }
    }
}

fn update_here(
    conn: &Connection,
    id: &str,
    patch: EndpointPatch<'_>,
) -> Result<(Endpoint, Vec<String>)> {
    let mut ep = find(conn, id)?;
    let mut applied = Vec::new();
    if let Some(u) = patch.url {
        ep.url = validate_url(u)?;
        require_system_for_loopback(conn, &ep.url, &resolve_instance(&ep.instance_id)?)?;
        applied.push("url".to_owned());
    }
    if let Some(p) = patch.protocol {
        ep.protocol = validate_protocol(p)?;
        applied.push("protocol".to_owned());
    }
    if let Some(t) = patch.tags {
        ep.tags = validate_tags(t)?;
        applied.push("tags".to_owned());
    }
    if let Some(l) = patch.label {
        ep.label = validate_label(Some(l));
        applied.push("label".to_owned());
    }
    if applied.is_empty() {
        bail!("no fields to update; pass at least one flag");
    }
    if !store::update(conn, &(&ep).into())? {
        bail!("service endpoint {id:?} not found");
    }
    Ok((ep, applied))
}

pub async fn delete(ctx: &contract::ToolCtx, id: &str) -> Result<bool> {
    let owner = {
        let conn = db::open_default()?;
        match store::get(&conn, id)? {
            None => return Ok(false),
            Some(row) => owner_of(&conn, &row.origin_system_id),
        }
    };
    match owner {
        Owner::Here if ctx.dry_run() => Ok(true),
        Owner::Here => store::delete(&db::open_default()?, id),
        Owner::Origin(origin) => {
            let out: EndpointDeleteOutput = on_origin(
                ctx,
                &origin,
                "service.instance.endpoint.delete",
                &serde_json::json!({ "id": id, "dryRun": ctx.dry_run() }),
            )
            .await?;
            Ok(out.changed)
        }
    }
}

#[derive(Debug)]
pub struct PartialInstanceDelete {
    pub deleted: Vec<String>,
    pub remaining: Vec<String>,
    pub reference: String,
}

impl std::fmt::Display for PartialInstanceDelete {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "the delete stopped partway (ref {}); deleted endpoints: [{}]; endpoints still present: [{}]; run the delete again to finish it",
            self.reference,
            self.deleted.join(", "),
            self.remaining.join(", "),
        )
    }
}

impl std::error::Error for PartialInstanceDelete {}

const ENDPOINT_DELETE: &str = "service.instance.endpoint.delete";

async fn delete_on_origin(
    ctx: &contract::ToolCtx,
    origin: &str,
    id: &str,
    dry_run: bool,
) -> Result<EndpointDeleteOutput> {
    let args = serde_json::json!({ "id": id, "dryRun": dry_run });
    Ok(serde_json::from_value(
        dispatch::run_on_system(origin, ENDPOINT_DELETE, args, ctx).await?,
    )?)
}

pub async fn delete_for_instance(ctx: &contract::ToolCtx, instance_id: &str) -> Result<usize> {
    let mut by_origin = std::collections::BTreeMap::<String, Vec<String>>::new();
    let mut here = Vec::new();
    {
        let conn = db::open_default()?;
        for row in store::list(&conn, Some(instance_id))? {
            match owner_of(&conn, &row.origin_system_id) {
                Owner::Here => here.push(row.id),
                Owner::Origin(origin) => by_origin.entry(origin).or_default().push(row.id),
            }
        }
    }
    for (origin, ids) in &by_origin {
        let Some(probe) = ids.first() else { continue };
        if let Err(e) = delete_on_origin(ctx, origin, probe, true).await {
            let reference = reference(ctx);
            audit_origin_failure(&reference, ENDPOINT_DELETE, origin, &e);
            bail!("the delete was refused; nothing was deleted (ref {reference})");
        }
    }
    let foreign: Vec<(&str, &str)> = by_origin
        .iter()
        .flat_map(|(origin, ids)| ids.iter().map(|id| (origin.as_str(), id.as_str())))
        .collect();
    let mut deleted = 0;
    for (done, (origin, id)) in foreign.iter().enumerate() {
        match delete_on_origin(ctx, origin, id, false).await {
            Ok(out) => deleted += usize::from(out.changed),
            Err(e) => {
                let reference = reference(ctx);
                audit_origin_failure(&reference, ENDPOINT_DELETE, origin, &e);
                let (deleted, remaining) = foreign.split_at(done);
                let ids = |part: &[(&str, &str)]| -> Vec<String> {
                    part.iter().map(|(_, id)| (*id).to_owned()).collect()
                };
                return Err(PartialInstanceDelete {
                    deleted: ids(deleted),
                    remaining: ids(remaining).into_iter().chain(here).collect(),
                    reference,
                }
                .into());
            }
        }
    }
    let conn = db::open_default()?;
    for id in here {
        deleted += usize::from(store::delete(&conn, &id)?);
    }
    Ok(deleted)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct LlmProvider {
    pub provider_id: String,
    pub instance_id: String,
    #[schemars(
        description = "`None` when the instance's host is unset or names no single known system."
    )]
    pub system_id: Option<SystemId>,
    #[schemars(
        description = "Relative to `system_id`: calls are forwarded to that system over the mesh, so a loopback URL reaches that system's own loopback."
    )]
    pub base_url: String,
    pub protocol: String,
}

/// Every LLM backend reachable through an enabled service instance: endpoints
/// tagged `llm` or speaking `openai-compatible`. Endpoints whose instance is
/// disabled or gone are omitted.
pub fn llm_providers(conn: &Connection) -> Result<Vec<LlmProvider>> {
    let live: std::collections::HashMap<String, InstanceRef> = instances()?
        .into_iter()
        .filter(|i| i.enabled)
        .map(|i| (i.id.clone(), i))
        .collect();
    let known = system::system_id::KnownSystems::load(conn);
    Ok(list(conn, None)?
        .into_iter()
        .filter(Endpoint::is_llm)
        .filter_map(|e| {
            let inst = live.get(&e.instance_id)?;
            let system_id = known.resolve(&inst.host);
            if system_id.is_none() && store::is_loopback(&e.url) {
                return None;
            }
            Some(LlmProvider {
                provider_id: e.id,
                instance_id: e.instance_id,
                system_id,
                base_url: e.url,
                protocol: e.protocol,
            })
        })
        .collect())
}

#[derive::orca_struct(args)]
#[serde(rename_all = "camelCase", default)]
#[derive(Debug)]
pub struct EndpointListArgs {
    #[arg(long)]
    #[orca(description = "Only endpoints of this instance (id or `<provider>/<instance>`).")]
    pub instance: Option<String>,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct EndpointListOutput {
    pub endpoints: Vec<Endpoint>,
}

#[orca_tool(
    id = "0398a3ca-a7c3-7e62-8851-1e631268f87d",
    domain = "service.instance.endpoint",
    verb = "list",
    role = "read",
    description = "List typed endpoints on service instances."
)]
fn service_instance_endpoint_list(
    args: EndpointListArgs,
    _ctx: &contract::ToolCtx,
) -> Result<EndpointListOutput> {
    let EndpointListArgs { instance } = args;
    let conn = db::open_default()?;
    let instance_id = instance
        .as_deref()
        .map(|k| resolve_instance(k).map(|i| i.id))
        .transpose()?;
    Ok(EndpointListOutput {
        endpoints: list(&conn, instance_id.as_deref())?,
    })
}

#[derive(Debug, clap::Args, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct EndpointCreateArgs {
    #[arg(long)]
    #[schemars(description = "Owning instance: id or `<provider>/<instance>`.")]
    #[arg(help = "Owning instance: id or `<provider>/<instance>`")]
    pub instance: String,
    #[arg(long)]
    #[schemars(
        description = "Base URL: https to any host, or http to a private address or LAN name. No credentials, query, or fragment."
    )]
    #[arg(
        help = "Base URL: https to any host, or http to a private address or LAN name. No credentials, query, or fragment."
    )]
    pub url: String,
    #[arg(long)]
    #[schemars(description = "Wire protocol, e.g. `http`, `openai-compatible`, `ollama`.")]
    #[arg(help = "Wire protocol, e.g. `http`, `openai-compatible`, `ollama`.")]
    pub protocol: String,
    #[arg(long = "tag", action = clap::ArgAction::Append)]
    #[serde(default)]
    #[schemars(description = "Repeatable. `llm` marks the endpoint as an LLM provider.")]
    #[arg(help = "Repeatable. `llm` marks the endpoint as an LLM provider.")]
    pub tags: Vec<String>,
    #[arg(long)]
    #[serde(default)]
    pub label: Option<String>,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct EndpointOutput {
    pub endpoint: Endpoint,
}

#[orca_tool(
    id = "8094ba9b-33b2-7212-8a4f-b106ca308f81",
    domain = "service.instance.endpoint",
    verb = "create",
    description = "Add a typed endpoint to a service instance."
)]
fn service_instance_endpoint_create(
    args: EndpointCreateArgs,
    _ctx: &contract::ToolCtx,
) -> Result<EndpointOutput> {
    let EndpointCreateArgs {
        instance,
        url,
        protocol,
        tags,
        label,
    } = args;
    let conn = db::open_default()?;
    let endpoint = create(
        &conn,
        NewEndpoint {
            instance: &instance,
            url: &url,
            protocol: &protocol,
            tags: &tags,
            label: label.as_deref(),
        },
    )?;
    Ok(EndpointOutput { endpoint })
}

#[derive(Debug, clap::Args, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct EndpointUpdateArgs {
    #[arg(long)]
    pub id: Id,
    #[arg(long)]
    #[serde(default)]
    pub url: Option<String>,
    #[arg(long)]
    #[serde(default)]
    pub protocol: Option<String>,
    #[arg(long = "tag", action = clap::ArgAction::Append)]
    #[serde(default)]
    #[schemars(
        description = "Replaces the whole tag set. Repeatable; `tags: []` clears every tag."
    )]
    #[arg(help = "Replaces the whole tag set. Repeatable; `tags: []` clears every tag.")]
    pub tags: Option<Vec<String>>,
    #[arg(long)]
    #[serde(default)]
    #[schemars(description = "Empty string clears the label.")]
    #[arg(help = "Empty string clears the label")]
    pub label: Option<String>,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct EndpointUpdateOutput {
    pub endpoint: Endpoint,
    pub applied: Vec<String>,
}

#[orca_tool(
    id = "6455b50c-e264-777f-b0f9-6f15171d67d0",
    domain = "service.instance.endpoint",
    verb = "update",
    description = "Update a typed endpoint on a service instance."
)]
async fn service_instance_endpoint_update(
    args: EndpointUpdateArgs,
    ctx: &contract::ToolCtx,
) -> Result<EndpointUpdateOutput> {
    let (endpoint, applied) = update(
        ctx,
        args.id.as_str(),
        EndpointPatch {
            url: args.url.as_deref(),
            protocol: args.protocol.as_deref(),
            tags: args.tags.as_deref(),
            label: args.label.as_deref(),
        },
    )
    .await?;
    Ok(EndpointUpdateOutput { endpoint, applied })
}

#[derive(Debug, clap::Args, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct EndpointDeleteArgs {
    #[arg(long)]
    pub id: Id,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct EndpointDeleteOutput {
    pub id: String,
    pub changed: bool,
}

#[orca_tool(
    id = "d31f88ee-6aee-7371-a8bd-83b26eea0c46",
    domain = "service.instance.endpoint",
    verb = "delete",
    dry_run_aware = true,
    description = "Remove a typed endpoint from a service instance."
)]
async fn service_instance_endpoint_delete(
    args: EndpointDeleteArgs,
    ctx: &contract::ToolCtx,
) -> Result<EndpointDeleteOutput> {
    let changed = delete(ctx, &args.id).await?;
    Ok(EndpointDeleteOutput {
        id: args.id.into_string(),
        changed,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::service_instance::EndpointRow;
    use utils::json::JsonRpcValue;

    fn instance(name: &str, host: &str, enabled: bool) -> EndpointRow {
        EndpointRow {
            name: name.into(),
            host: host.into(),
            runtime: String::new(),
            method: String::new(),
            routes: plugin_toolkit::route::Routes::default(),
            enabled,
        }
    }

    const HERE: &str = "sys-here";
    const PEER: &str = "sys-peer";

    fn run<F: Future>(f: F) -> F::Output {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(f)
    }

    fn ctx_at(dir: &std::path::Path) -> contract::ToolCtx {
        contract::ToolCtx::new(std::sync::Arc::new(contract::config::Config {
            anthropic_api_key: None,
            lmstudio_url: String::new(),
            ollama_url: String::new(),
            default_model: contract::config::Model::LMStudio {
                id: String::new(),
                url: String::new(),
            },
            app_dir: dir.to_path_buf(),
            memory_root: dir.to_path_buf(),
            db_path: dir.join("t.db"),
            ports: contract::config::Ports::default(),
            env: contract::config::OrcaEnv::default(),
            dev_mode: contract::config::DevMode::Off,
        }))
    }

    fn ctx() -> contract::ToolCtx {
        ctx_at(&std::env::temp_dir())
    }

    #[derive(Default)]
    struct FakeOrigin {
        unreachable: bool,
        down: Option<&'static str>,
        fails_real_delete: std::sync::Mutex<Option<&'static str>>,
        gone: std::sync::Mutex<HashSet<String>>,
        calls: std::sync::Mutex<Vec<(String, String, JsonRpcValue)>>,
    }

    #[async_trait::async_trait]
    impl contract::RemoteExec for FakeOrigin {
        async fn exec(
            &self,
            peer: &str,
            tool: &str,
            args: JsonRpcValue,
            _origin: contract::RemoteCallOrigin,
        ) -> Result<JsonRpcValue> {
            if self.unreachable || self.down == Some(peer) {
                bail!("no route to {peer}");
            }
            self.calls
                .lock()
                .unwrap()
                .push((peer.into(), tool.into(), args.clone()));
            Ok(match tool {
                "service.instance.endpoint.delete" => {
                    let id = args["id"].as_str().unwrap().to_owned();
                    let changed = if args["dryRun"] == true {
                        !self.gone.lock().unwrap().contains(&id)
                    } else if *self.fails_real_delete.lock().unwrap() == Some(peer) {
                        bail!("{peer} lost its database");
                    } else {
                        self.gone.lock().unwrap().insert(id)
                    };
                    serde_json::json!({ "id": args["id"], "changed": changed })
                }
                _ => serde_json::json!({
                    "endpoint": {
                        "id": args["id"], "instanceId": "i", "url": args["url"],
                        "protocol": "http", "tags": [], "originSystemId": peer,
                    },
                    "applied": ["url"],
                }),
            })
        }
    }

    fn ctx_reaching(origin: std::sync::Arc<FakeOrigin>) -> contract::ToolCtx {
        let mut ctx = ctx();
        let exec: std::sync::Arc<dyn contract::RemoteExec> = origin;
        ctx.register_service(exec);
        ctx
    }

    fn foreign_endpoint(conn: &Connection, instance: &str) -> Endpoint {
        let ep = Endpoint {
            id: utils::id::new(),
            instance_id: resolve_instance(instance).unwrap().id,
            url: "https://peer.example".into(),
            protocol: "http".into(),
            tags: BTreeSet::new(),
            label: None,
            origin_system_id: PEER.into(),
        };
        store::upsert(conn, &(&ep).into()).unwrap();
        ep
    }

    fn stamp_local_system(conn: &Connection) {
        db::settings::set(conn, db::config_store::LOCAL_SYSTEM_ID_SETTING, HERE).unwrap();
    }

    fn with_db(f: impl FnOnce(&Connection)) {
        let dir = tempfile::tempdir().unwrap();
        db::with_thread_db_path(&dir.path().join("t.db"), || {
            let conn = db::open_default().unwrap();
            stamp_local_system(&conn);
            f(&conn);
        });
    }

    fn new<'a>(
        instance: &'a str,
        url: &'a str,
        protocol: &'a str,
        tags: &'a [String],
    ) -> NewEndpoint<'a> {
        NewEndpoint {
            instance,
            url,
            protocol,
            tags,
            label: None,
        }
    }

    #[test]
    fn protocol_and_tags_are_lowercase_tokens() {
        assert_eq!(
            validate_protocol(" OpenAI-Compatible ").unwrap(),
            "openai-compatible"
        );
        assert!(validate_protocol("").is_err());
        assert!(validate_protocol("has space").is_err());
        let tags = validate_tags(&["LLM".into(), "llm".into(), "gpu".into()]).unwrap();
        assert_eq!(tags.into_iter().collect::<Vec<_>>(), vec!["gpu", "llm"]);
        assert!(validate_tags(&[String::new()]).is_err());
    }

    #[test]
    fn an_endpoint_round_trips_by_instance_name_or_id() {
        with_db(|conn| {
            endpoint_db::insert(&instance("ollama/main", "node-12", true)).unwrap();
            let inst = resolve_instance("ollama/main").unwrap();
            assert!(utils::id::is_uuidv7(&inst.id));
            assert_eq!(resolve_instance(&inst.id).unwrap(), inst);

            let tags = vec!["llm".to_owned()];
            let mut n = new("ollama/main", "http://10.0.10.21:1234/v1", "ollama", &tags);
            n.label = Some("  gpu box ");
            let ep = create(conn, n).unwrap();
            assert!(utils::id::is_uuidv7(&ep.id));
            assert_eq!(ep.instance_id, inst.id);
            assert_eq!(ep.label.as_deref(), Some("gpu box"));
            assert_eq!(list(conn, Some(&inst.id)).unwrap(), vec![ep.clone()]);

            let (updated, applied) = run(update(
                &ctx(),
                &ep.id,
                EndpointPatch {
                    protocol: Some("openai-compatible"),
                    label: Some(""),
                    ..Default::default()
                },
            ))
            .unwrap();
            assert_eq!(applied, vec!["protocol", "label"]);
            assert_eq!(updated.protocol, "openai-compatible");
            assert_eq!(updated.label, None);
            assert_eq!(list(conn, None).unwrap(), vec![updated]);

            let (cleared, _) = run(update(
                &ctx(),
                &ep.id,
                EndpointPatch {
                    tags: Some(&[]),
                    ..Default::default()
                },
            ))
            .unwrap();
            assert!(cleared.tags.is_empty());

            assert!(run(update(&ctx(), &ep.id, EndpointPatch::default())).is_err());
            assert!(run(delete(&ctx(), &ep.id)).unwrap());
            assert!(list(conn, None).unwrap().is_empty());
        });
    }

    #[test]
    fn create_refuses_until_this_system_has_an_id() {
        let dir = tempfile::tempdir().unwrap();
        db::with_thread_db_path(&dir.path().join("t.db"), || {
            let conn = db::open_default().unwrap();
            endpoint_db::insert(&instance("ollama/main", "", true)).unwrap();
            let refused = create(&conn, new("ollama/main", "https://a.example", "http", &[]));
            assert!(refused.unwrap_err().to_string().contains("no id yet"));
            stamp_local_system(&conn);
            let ep = create(&conn, new("ollama/main", "https://a.example", "http", &[])).unwrap();
            assert_eq!(ep.origin_system_id, HERE);
        });
    }

    #[test]
    fn a_foreign_endpoint_change_is_applied_on_its_origin_not_here() {
        with_db(|conn| {
            endpoint_db::insert(&instance("ollama/main", "", true)).unwrap();
            let ep = foreign_endpoint(conn, "ollama/main");
            let origin = std::sync::Arc::new(FakeOrigin::default());
            let ctx = ctx_reaching(std::sync::Arc::clone(&origin));

            let (out, _) = run(update(
                &ctx,
                &ep.id,
                EndpointPatch {
                    url: Some("https://moved.example"),
                    ..Default::default()
                },
            ))
            .unwrap();
            assert_eq!(out.url, "https://moved.example");
            assert!(run(delete(&ctx, &ep.id)).unwrap());

            let calls = origin.calls.lock().unwrap().clone();
            assert_eq!(calls.len(), 2);
            assert_eq!(calls[0].0, PEER);
            assert_eq!(calls[0].1, "service.instance.endpoint.update");
            assert_eq!(calls[0].2["id"], ep.id.as_str());
            assert_eq!(calls[0].2["url"], "https://moved.example");
            assert_eq!(
                (calls[1].1.as_str(), &calls[1].2),
                (
                    "service.instance.endpoint.delete",
                    &serde_json::json!({ "id": ep.id, "dryRun": false })
                )
            );
            assert_eq!(list(conn, None).unwrap(), vec![ep]);
        });
    }

    #[test]
    fn an_unreachable_origin_refuses_the_change_and_leaves_the_row() {
        with_db(|conn| {
            endpoint_db::insert(&instance("ollama/main", "", true)).unwrap();
            let ep = foreign_endpoint(conn, "ollama/main");
            let ctx = ctx_reaching(std::sync::Arc::new(FakeOrigin {
                unreachable: true,
                ..Default::default()
            }));

            let url = EndpointPatch {
                url: Some("https://moved.example"),
                ..Default::default()
            };
            let err = format!("{:#}", run(update(&ctx, &ep.id, url)).unwrap_err());
            assert!(
                err.contains("the change was refused; nothing was changed (ref "),
                "{err}"
            );
            assert!(!err.contains(PEER) && !err.contains(&ep.id), "{err}");
            assert!(run(delete(&ctx, &ep.id)).is_err());
            assert!(run(crate::service_instance::remove(&ctx, "ollama/main")).is_err());
            assert_eq!(list(conn, None).unwrap(), vec![ep.clone()]);
            assert!(resolve_instance("ollama/main").is_ok());

            let label = EndpointPatch {
                label: Some("mine"),
                ..Default::default()
            };
            let (relabelled, _) = run(update(&ctx, &ep.id, label)).unwrap();
            assert_eq!(relabelled.label.as_deref(), Some("mine"));
            assert_eq!(relabelled.url, ep.url);
        });
    }

    #[test]
    fn deleting_an_instance_sends_foreign_endpoints_to_their_origin() {
        with_db(|conn| {
            endpoint_db::insert(&instance("ollama/main", "", true)).unwrap();
            let mine = create(conn, new("ollama/main", "https://a.example", "http", &[])).unwrap();
            let theirs = foreign_endpoint(conn, "ollama/main");
            let origin = std::sync::Arc::new(FakeOrigin::default());

            assert!(
                run(crate::service_instance::remove(
                    &ctx_reaching(std::sync::Arc::clone(&origin)),
                    "ollama/main"
                ))
                .unwrap()
            );
            let calls = origin.calls.lock().unwrap().clone();
            let sent: Vec<(&str, bool)> = calls
                .iter()
                .map(|(_, tool, args)| (tool.as_str(), args["dryRun"] == true))
                .collect();
            assert_eq!(
                sent,
                [
                    ("service.instance.endpoint.delete", true),
                    ("service.instance.endpoint.delete", false)
                ]
            );
            assert_eq!(calls[1].2["id"], theirs.id.as_str());
            assert!(store::get(conn, &mine.id).unwrap().is_none());
            assert!(store::get(conn, &theirs.id).unwrap().is_some());
        });
    }

    #[test]
    fn one_unreachable_origin_stops_an_instance_delete_before_anything_is_deleted() {
        const DOWN: &str = "sys-down";
        with_db(|conn| {
            endpoint_db::insert(&instance("ollama/main", "", true)).unwrap();
            let mine = create(conn, new("ollama/main", "https://a.example", "http", &[])).unwrap();
            let reachable = foreign_endpoint(conn, "ollama/main");
            let stranded = Endpoint {
                id: utils::id::new(),
                origin_system_id: DOWN.into(),
                ..reachable.clone()
            };
            store::upsert(conn, &(&stranded).into()).unwrap();
            let origin = std::sync::Arc::new(FakeOrigin {
                down: Some(DOWN),
                ..Default::default()
            });

            let err = run(crate::service_instance::remove(
                &ctx_reaching(std::sync::Arc::clone(&origin)),
                "ollama/main",
            ))
            .unwrap_err();
            let text = format!("{err:#}");
            assert!(
                text.contains("the delete was refused; nothing was deleted (ref "),
                "{text}"
            );
            for leak in [DOWN, PEER, &mine.instance_id, "no route"] {
                assert!(!text.contains(leak), "{leak} leaked: {text}");
            }
            let calls = origin.calls.lock().unwrap().clone();
            assert!(
                calls.iter().all(|(_, _, args)| args["dryRun"] == true),
                "{calls:?}"
            );
            for ep in [&mine, &reachable, &stranded] {
                assert!(store::get(conn, &ep.id).unwrap().is_some());
            }
            assert!(resolve_instance("ollama/main").is_ok());
        });
    }

    #[test]
    fn a_real_delete_failing_on_one_origin_names_what_was_deleted_and_a_rerun_finishes() {
        const FLAKY: &str = "sys-quirky";
        with_db(|conn| {
            endpoint_db::insert(&instance("ollama/main", "", true)).unwrap();
            let mine = create(conn, new("ollama/main", "https://a.example", "http", &[])).unwrap();
            let first = foreign_endpoint(conn, "ollama/main");
            let second = foreign_endpoint(conn, "ollama/main");
            let flaky = Endpoint {
                id: utils::id::new(),
                origin_system_id: FLAKY.into(),
                ..first.clone()
            };
            store::upsert(conn, &(&flaky).into()).unwrap();
            let origin = std::sync::Arc::new(FakeOrigin::default());
            *origin.fails_real_delete.lock().unwrap() = Some(FLAKY);
            let ctx = ctx_reaching(std::sync::Arc::clone(&origin));

            let err = run(crate::service_instance::remove(&ctx, "ollama/main")).unwrap_err();
            let partial = err
                .downcast_ref::<PartialInstanceDelete>()
                .expect("{err:#}");
            assert_eq!(partial.deleted, [first.id, second.id]);
            assert_eq!(partial.remaining, [flaky.id.clone(), mine.id.clone()]);
            let dry_runs: Vec<String> = origin
                .calls
                .lock()
                .unwrap()
                .iter()
                .filter(|(_, _, args)| args["dryRun"] == true)
                .map(|(peer, _, _)| peer.clone())
                .collect();
            assert_eq!(dry_runs, [PEER, FLAKY]);
            assert!(resolve_instance("ollama/main").is_ok());

            *origin.fails_real_delete.lock().unwrap() = None;
            assert!(run(crate::service_instance::remove(&ctx, "ollama/main")).unwrap());
            assert!(resolve_instance("ollama/main").is_err());
            assert!(origin.gone.lock().unwrap().contains(&flaky.id));
            assert!(store::get(conn, &mine.id).unwrap().is_none());
        });
    }

    #[test]
    fn an_empty_patch_is_refused_even_for_a_foreign_endpoint() {
        with_db(|conn| {
            endpoint_db::insert(&instance("ollama/main", "", true)).unwrap();
            let ep = foreign_endpoint(conn, "ollama/main");
            let origin = std::sync::Arc::new(FakeOrigin::default());
            let err = run(update(
                &ctx_reaching(std::sync::Arc::clone(&origin)),
                &ep.id,
                EndpointPatch::default(),
            ))
            .unwrap_err();
            assert!(err.to_string().contains("no fields to update"), "{err}");
            assert!(origin.calls.lock().unwrap().is_empty());
        });
    }

    #[test]
    fn create_refuses_an_unknown_instance_or_invalid_fields() {
        with_db(|conn| {
            endpoint_db::insert(&instance("ollama/main", "", true)).unwrap();
            assert!(create(conn, new("nope/x", "https://a.example", "http", &[])).is_err());
            assert!(
                create(
                    conn,
                    new("ollama/main", "https://u:p@a.example", "http", &[])
                )
                .is_err()
            );
            assert!(create(conn, new("ollama/main", "https://a.example", "", &[])).is_err());
            assert!(list(conn, None).unwrap().is_empty());
        });
    }

    fn seed_llm_endpoints(conn: &Connection) -> (String, Endpoint, Endpoint, Endpoint) {
        let node_12 = utils::id::new();
        db::mesh::peerdb::upsert_peer(
            conn,
            db::mesh::peerdb::PeerEndpoint {
                peer_id: &node_12,
                hostname: "node-12",
                addr: "node-12.example",
                port: 8099,
            },
            None,
            "",
        )
        .unwrap();
        endpoint_db::insert(&instance("ollama/main", "node-12", true)).unwrap();
        endpoint_db::insert(&instance("vllm/off", "node-11", false)).unwrap();
        endpoint_db::insert(&instance("unknown/main", "no-such-host", true)).unwrap();
        assert_eq!(
            system::system_id::resolve(conn, &node_12),
            Some(node_12.parse().unwrap())
        );
        assert_eq!(system::system_id::resolve(conn, &utils::id::new()), None);
        endpoint_db::insert(&instance("syncthing/main", "", true)).unwrap();
        let llm = vec!["llm".to_owned()];
        let tagged = create(
            conn,
            new("ollama/main", "http://127.0.0.1:11434", "ollama", &llm),
        )
        .unwrap();
        let compat = create(
            conn,
            new(
                "syncthing/main",
                "https://openai.example.com/v1",
                OPENAI_COMPATIBLE,
                &[],
            ),
        )
        .unwrap();
        create(
            conn,
            new("syncthing/main", "https://sync.example.com", "http", &[]),
        )
        .unwrap();
        create(
            conn,
            new(
                "vllm/off",
                "https://vllm.example.com/v1",
                OPENAI_COMPATIBLE,
                &[],
            ),
        )
        .unwrap();
        let unresolved = create(
            conn,
            new(
                "unknown/main",
                "https://unknown.example.com/v1",
                OPENAI_COMPATIBLE,
                &[],
            ),
        )
        .unwrap();

        create(
            conn,
            new(
                "unknown/main",
                "http://localhost:1234",
                OPENAI_COMPATIBLE,
                &[],
            ),
        )
        .unwrap_err();
        (node_12, tagged, compat, unresolved)
    }

    #[test]
    fn llm_providers_are_llm_tagged_or_openai_compatible_on_live_instances() {
        with_db(|conn| {
            let (node_12, tagged, compat, unresolved) = seed_llm_endpoints(conn);
            let mut got = llm_providers(conn).unwrap();
            got.sort_by(|a, b| a.base_url.cmp(&b.base_url));
            let ollama = resolve_instance("ollama/main").unwrap();
            let sync = resolve_instance("syncthing/main").unwrap();
            let unknown = resolve_instance("unknown/main").unwrap();
            assert_eq!(
                got,
                vec![
                    LlmProvider {
                        provider_id: tagged.id,
                        instance_id: ollama.id,
                        system_id: Some(node_12.parse().unwrap()),
                        base_url: "http://127.0.0.1:11434".into(),
                        protocol: "ollama".into(),
                    },
                    LlmProvider {
                        provider_id: compat.id,
                        instance_id: sync.id,
                        system_id: None,
                        base_url: "https://openai.example.com/v1".into(),
                        protocol: OPENAI_COMPATIBLE.into(),
                    },
                    LlmProvider {
                        provider_id: unresolved.id,
                        instance_id: unknown.id,
                        system_id: None,
                        base_url: "https://unknown.example.com/v1".into(),
                        protocol: OPENAI_COMPATIBLE.into(),
                    },
                ]
            );
        });
    }

    #[test]
    fn deleting_an_instance_takes_its_endpoints_with_it() {
        with_db(|conn| {
            endpoint_db::insert(&instance("ollama/main", "", true)).unwrap();
            endpoint_db::insert(&instance("vllm/main", "", true)).unwrap();
            let doomed = resolve_instance("ollama/main").unwrap();
            create(conn, new("ollama/main", "https://a.example", "http", &[])).unwrap();
            let kept = create(conn, new("vllm/main", "https://b.example", "http", &[])).unwrap();

            let remove = |key: &str| run(crate::service_instance::remove(&ctx(), key)).unwrap();
            assert!(remove("ollama/main"));
            assert_eq!(list(conn, None).unwrap(), vec![kept.clone()]);
            assert!(store::list(conn, Some(&doomed.id)).unwrap().is_empty());
            assert!(!remove("ollama/main"));

            assert!(remove(&kept.instance_id));
            assert!(list(conn, None).unwrap().is_empty());
            assert!(resolve_instance("vllm/main").is_err());
        });
    }

    #[test]
    fn a_corrupt_instance_row_does_not_hide_its_siblings() {
        with_db(|conn| {
            endpoint_db::insert(&instance("ollama/main", "node-12", true)).unwrap();
            endpoint_db::insert(&instance("vllm/broken", "", true)).unwrap();
            endpoint_db::insert(&instance("lmstudio/old", "", true)).unwrap();
            conn.execute(
                "UPDATE endpoints SET config = '{not json' WHERE name = 'vllm/broken'",
                [],
            )
            .unwrap();
            conn.execute(
                "UPDATE endpoints SET config = '{\"host\": 5, \"runtime\": \"docker\"}' WHERE name = 'lmstudio/old'",
                [],
            )
            .unwrap();

            let names: Vec<String> = instances().unwrap().into_iter().map(|i| i.name).collect();
            assert_eq!(names, vec!["lmstudio/old", "ollama/main"]);
            let retyped = endpoint_db::get("lmstudio/old").unwrap().unwrap();
            assert_eq!(
                (retyped.host.as_str(), retyped.runtime.as_str()),
                ("", "docker")
            );
            assert!(endpoint_db::get("vllm/broken").is_err());
        });
    }

    #[test]
    fn a_corrupt_instance_row_can_still_be_deleted() {
        with_db(|conn| {
            endpoint_db::insert(&instance("vllm/broken", "", true)).unwrap();
            conn.execute(
                "UPDATE endpoints SET config = '{not json' WHERE name = 'vllm/broken'",
                [],
            )
            .unwrap();
            let id: String = conn
                .query_row(
                    "SELECT id FROM endpoints WHERE name = 'vllm/broken'",
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            assert!(run(crate::service_instance::remove(&ctx(), &id)).unwrap());
            assert!(endpoint_db::get("vllm/broken").unwrap().is_none());
        });
    }

    #[test]
    fn endpoints_of_a_vanished_instance_are_not_listed() {
        with_db(|conn| {
            endpoint_db::insert(&instance("ollama/main", "", true)).unwrap();
            create(conn, new("ollama/main", "https://a.example", "http", &[])).unwrap();
            endpoint_db::remove("ollama/main").unwrap();
            assert!(list(conn, None).unwrap().is_empty());
        });
    }

    #[test]
    fn endpoint_verbs_register_with_read_list_and_admin_gated_writes() {
        let names = dispatch::names();
        for verb in ["list", "create", "update", "delete"] {
            let name = format!("service.instance.endpoint.{verb}");
            assert!(names.contains(&name.as_str()), "missing {name}");
        }
        assert_eq!(
            dispatch::required_role("service.instance.endpoint.list"),
            Some("read")
        );
        let gated = dispatch::execute_gated_names();
        for verb in ["create", "update", "delete"] {
            let name = format!("service.instance.endpoint.{verb}");
            assert_eq!(dispatch::required_role(&name), Some("admin"), "{name}");
            assert!(gated.contains(&name.as_str()), "{name} must accept dryRun");
        }
        assert!(!gated.contains(&"service.instance.endpoint.list"));
    }

    #[test]
    fn instance_delete_is_admin_gated_and_accepts_dry_run() {
        let gated = dispatch::execute_gated_names();
        assert_eq!(
            dispatch::required_role("service.instance.delete"),
            Some("admin")
        );
        assert!(gated.contains(&"service.instance.delete"));
        for read in ["service.instance.list", "service.instance.detail"] {
            assert!(!gated.contains(&read), "{read} must not be execute-gated");
        }
    }

    #[test]
    fn instance_list_and_detail_show_endpoints() {
        let dir = tempfile::tempdir().unwrap();
        db::with_thread_db_path(&dir.path().join("t.db"), || {
            let conn = db::open_default().unwrap();
            stamp_local_system(&conn);
            endpoint_db::insert(&instance("ollama/main", "node-12", true)).unwrap();
            endpoint_db::insert(&instance("syncthing/main", "", true)).unwrap();
            let ep = create(
                &conn,
                new("ollama/main", "http://10.0.10.21:1234", "lmstudio", &[]),
            )
            .unwrap();
            drop(conn);
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            let ctx = ctx_at(dir.path());
            let listed = rt
                .block_on(dispatch::dispatch(
                    "service.instance.list",
                    serde_json::json!({}),
                    &ctx,
                ))
                .unwrap();
            let rows = listed["endpoints"].as_array().unwrap();
            assert_eq!(rows.len(), 2);
            assert_eq!(rows[0]["name"], "ollama/main");
            assert_eq!(rows[0]["endpoints"][0]["id"], ep.id.as_str());
            assert_eq!(rows[1]["endpoints"].as_array().unwrap().len(), 0);

            let detail = rt
                .block_on(dispatch::dispatch(
                    "service.instance.detail",
                    serde_json::json!({"name": "ollama/main"}),
                    &ctx,
                ))
                .unwrap();
            assert_eq!(
                detail["endpoint"]["endpoints"][0]["url"],
                "http://10.0.10.21:1234"
            );
            assert_eq!(detail["endpoint"]["id"], ep.instance_id.as_str());

            let by_id = rt
                .block_on(dispatch::dispatch(
                    "service.instance.detail",
                    serde_json::json!({"name": ep.instance_id}),
                    &ctx,
                ))
                .unwrap();
            assert_eq!(by_id["endpoint"]["name"], "ollama/main");
        });
    }
}
