//! The registry of service INSTANCES — "this syncthing lives at these routes".
//!
//! Until this existed, orca knew service *providers* (what backends are loaded)
//! but nothing addressable to reach. `service.health` therefore iterated
//! providers and handed each an address-less `Endpoint`, so it could not work
//! for any provider no matter how well its backend was implemented (#615):
//!
//! ```text
//! syncthing instance '' has no URL-addressable route
//! ```
//!
//! Note the blank instance name — that is the empty endpoint talking.
//!
//! Instances are `(provider, instance)` addressed by an ordered `routes[]`, on
//! the shared, mesh-replicated `endpoints` table rather than a table of their
//! own: an instance registered on one host is reachable from any host, which is
//! the whole point of a fleet control plane. `provider` is the tag `service`,
//! and `name` is `<backend>/<instance>` so two providers may each have a `main`.
//!
//! Secrets are NOT stored here. A token belongs in the secret store; this row
//! carries only the non-secret descriptor.

use std::collections::HashMap;

use anyhow::Result;
use derive::orca_tool;
use plugin_toolkit::endpoint_resource;
use rusqlite::Connection;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::service_endpoint::Endpoint;

/// One registered service instance. `routes` is supplied by the macro as the
/// first-class ordered set — index 0 is primary — so nothing here is a scalar
/// URL.
#[endpoint_resource(
    plugin = "service.instance",
    lww = "updated_at",
    skip = "list, detail, delete"
)]
pub struct ServiceInstanceRow {
    /// `<backend>/<instance>` — e.g. `syncthing/willow`.
    pub name: String,
    /// Deploy-target host the instance runs on. Empty when already-running.
    pub host: String,
    /// Runtime (`docker`/`podman`/`lxc`/`vm`). Empty = the backend's default.
    pub runtime: String,
    /// Backup method override (`tar`/`pbs`). Empty = auto-select.
    pub method: String,
    pub enabled: bool,
}

/// Compose the registry key for a `(provider, instance)` pair.
///
/// Two providers may legitimately each call an instance `main`, so the backend
/// name is part of the key rather than assumed unique.
pub fn key(provider: &str, instance: &str) -> String {
    format!("{}/{}", provider.trim(), instance.trim())
}

/// Split a registry key back into `(provider, instance)`.
///
/// An instance name may itself contain `/`, so this splits on the FIRST
/// separator only — the provider never does.
pub fn split_key(key: &str) -> Option<(&str, &str)> {
    let (provider, instance) = key.split_once('/')?;
    (!provider.is_empty() && !instance.is_empty()).then_some((provider, instance))
}

/// Every registered instance of any provider, disabled ones included.
pub fn all_instances() -> Result<Vec<EndpointRow>> {
    endpoint_db::list()
}

/// Every enabled registered instance, of any provider.
pub fn enabled_instances() -> Result<Vec<EndpointRow>> {
    Ok(all_instances()?.into_iter().filter(|r| r.enabled).collect())
}

/// Every registered instance of `provider`, in registration order.
pub fn instances_of(provider: &str) -> Result<Vec<EndpointRow>> {
    Ok(enabled_instances()?
        .into_iter()
        .filter(|r| split_key(&r.name).is_some_and(|(p, _)| p == provider))
        .collect())
}

#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ServiceInstanceView {
    pub id: String,
    pub name: String,
    pub host: String,
    pub runtime: String,
    pub method: String,
    pub routes: plugin_toolkit::route::Routes,
    pub enabled: bool,
    pub endpoints: Vec<Endpoint>,
}

fn views(conn: &Connection) -> Result<Vec<ServiceInstanceView>> {
    let mut endpoints: HashMap<String, Vec<Endpoint>> = HashMap::new();
    for e in db::service_endpoints::list(conn, None)? {
        endpoints
            .entry(e.instance_id.clone())
            .or_default()
            .push(e.into());
    }
    let mut out: Vec<ServiceInstanceView> = endpoint_db::list_with_ids()?
        .into_iter()
        .map(|(id, row)| ServiceInstanceView {
            endpoints: endpoints.remove(&id).unwrap_or_default(),
            id,
            name: row.name,
            host: row.host,
            runtime: row.runtime,
            method: row.method,
            routes: row.routes,
            enabled: row.enabled,
        })
        .collect();
    out.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(out)
}

#[derive(clap::Args, Serialize, Deserialize, JsonSchema, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct ServiceInstanceListArgs {
    /// Max instances to return this page (clamped to [1, 200]; default 50).
    #[arg(long)]
    pub limit: Option<u32>,
    /// Opaque cursor from a previous page's `nextCursor`. Omit for the first page.
    #[arg(long)]
    pub cursor: Option<String>,
}

#[derive(Serialize, Deserialize, JsonSchema, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct ServiceInstanceListOutput {
    pub endpoints: Vec<ServiceInstanceView>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next_cursor: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub total: Option<u64>,
}

/// List registered service instances with their typed endpoints.
#[orca_tool(domain = "service.instance", verb = "list")]
async fn service_instance_list(
    args: ServiceInstanceListArgs,
    _ctx: &contract::ToolCtx,
) -> Result<ServiceInstanceListOutput> {
    let conn = db::open_default()?;
    let params = contract::paging::PageParams {
        limit: args.limit,
        cursor: args.cursor,
    };
    let page = contract::paging::Page::from_slice(views(&conn)?, &params);
    Ok(ServiceInstanceListOutput {
        endpoints: page.items,
        next_cursor: page.next_cursor,
        total: page.total,
    })
}

#[derive(clap::Args, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ServiceInstanceDetailArgs {
    /// Instance id or `<provider>/<instance>` name.
    #[arg(long)]
    pub name: String,
}

#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ServiceInstanceDetailOutput {
    pub endpoint: ServiceInstanceView,
}

/// Show one service instance with its typed endpoints.
#[orca_tool(domain = "service.instance", verb = "detail")]
async fn service_instance_detail(
    args: ServiceInstanceDetailArgs,
    _ctx: &contract::ToolCtx,
) -> Result<ServiceInstanceDetailOutput> {
    let conn = db::open_default()?;
    let key = args.name.trim();
    let endpoint = views(&conn)?
        .into_iter()
        .find(|v| v.id == key || v.name == key)
        .ok_or_else(|| {
            plugin_toolkit::runtime::missing_row_error("service.instance", &args.name)
        })?;
    Ok(ServiceInstanceDetailOutput { endpoint })
}

/// Tombstones the endpoints of the instance `key` (its id or
/// `<provider>/<instance>` name), then hard-deletes the instance row. Endpoints
/// go first so a failure between the two leaves an instance without endpoints
/// rather than endpoints without an instance.
pub async fn remove(ctx: &contract::ToolCtx, key: &str) -> Result<bool> {
    let Some((id, name)) = endpoint_db::find_key(key.trim())? else {
        return Ok(false);
    };
    crate::service_endpoint::delete_for_instance(ctx, &id).await?;
    endpoint_db::remove(&name)
}

#[derive(clap::Args, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ServiceInstanceDeleteArgs {
    /// Instance id or `<provider>/<instance>` name.
    #[arg(long)]
    pub name: String,
}

#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ServiceInstanceDeleteOutput {
    pub name: String,
    pub changed: bool,
}

/// Remove a service instance and its typed endpoints.
#[orca_tool(domain = "service.instance", verb = "delete")]
async fn service_instance_delete(
    args: ServiceInstanceDeleteArgs,
    ctx: &contract::ToolCtx,
) -> Result<ServiceInstanceDeleteOutput> {
    let changed = remove(ctx, &args.name).await?;
    Ok(ServiceInstanceDeleteOutput {
        name: args.name,
        changed,
    })
}

#[derive(clap::Args, Serialize, Deserialize, JsonSchema, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct ServiceInstanceAuditArgs {}

/// A route of an orca-deployed instance that reaches it over loopback. Core
/// binds publishes to the LAN, so its workload must be redeployed with
/// `fix`.
#[derive(Serialize, Deserialize, JsonSchema, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct LoopbackUpstream {
    pub instance: String,
    pub host: String,
    pub route_kind: String,
    pub route_value: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub route_port: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fix: Option<String>,
}

/// The redeploy that adds a loopback publish for `instance`, every argument
/// shell-quoted. `None` when `instance` is not a `<provider>/<instance>` key.
fn loopback_fix(instance: &str, host: &str) -> Option<String> {
    let (service, name) = split_key(instance)?;
    let q = utils::shell::quote;
    Some(format!(
        "orca service create --action deploy --service {} --instance {} --host {} \
         --loopback-publish",
        q(service),
        q(name),
        q(host)
    ))
}

#[derive(Serialize, Deserialize, JsonSchema, Default)]
#[serde(rename_all = "camelCase")]
pub struct ServiceInstanceAuditOutput {
    pub loopback_upstreams: Vec<LoopbackUpstream>,
}

fn is_loopback_host(value: &str) -> bool {
    let host = value.trim().trim_matches(['[', ']']);
    host.eq_ignore_ascii_case("localhost")
        || host
            .parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.to_canonical().is_loopback())
}

fn loopback_upstreams(views: &[ServiceInstanceView]) -> Vec<LoopbackUpstream> {
    views
        .iter()
        .filter(|v| !v.host.trim().is_empty())
        .flat_map(|v| {
            v.routes
                .iter()
                .filter(|r| is_loopback_host(&r.value))
                .map(|r| LoopbackUpstream {
                    instance: v.name.clone(),
                    host: v.host.clone(),
                    route_kind: r.kind.clone(),
                    route_value: r.value.clone(),
                    route_port: r.port,
                    fix: loopback_fix(&v.name, &v.host),
                })
        })
        .collect()
}

/// Report the routes of orca-deployed service instances that point at
/// loopback. Read-only: it changes no route and no workload.
#[orca_tool(domain = "service.instance", verb = "audit", role = "any")]
async fn service_instance_audit(
    _args: ServiceInstanceAuditArgs,
    _ctx: &contract::ToolCtx,
) -> Result<ServiceInstanceAuditOutput> {
    let conn = db::open_default()?;
    Ok(ServiceInstanceAuditOutput {
        loopback_upstreams: loopback_upstreams(&views(&conn)?),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn view(name: &str, host: &str, routes: &[(&str, &str)]) -> ServiceInstanceView {
        ServiceInstanceView {
            id: name.into(),
            name: name.into(),
            host: host.into(),
            runtime: String::new(),
            method: String::new(),
            routes: routes
                .iter()
                .map(|(kind, value)| {
                    plugin_toolkit::route::Route::new(*kind, "http", *value, Some(8096))
                })
                .collect(),
            enabled: true,
            endpoints: Vec::new(),
        }
    }

    #[test]
    fn the_audit_lists_loopback_routes_of_deployed_instances_only() {
        let views = [
            view(
                "jellyfin/main",
                "host-a",
                &[("lan_v4", "10.0.0.15"), ("upstream", "127.0.0.1")],
            ),
            view(
                "plex/main",
                "host-b",
                &[("upstream", "localhost"), ("lan_v6", "::1")],
            ),
            view("external/main", "", &[("upstream", "127.0.0.1")]),
        ];
        let found: Vec<(String, String)> = loopback_upstreams(&views)
            .into_iter()
            .map(|u| (u.instance, u.route_value))
            .collect();
        assert_eq!(
            found,
            vec![
                ("jellyfin/main".to_string(), "127.0.0.1".to_string()),
                ("plex/main".to_string(), "localhost".to_string()),
                ("plex/main".to_string(), "::1".to_string()),
            ]
        );
    }

    #[test]
    fn each_loopback_upstream_names_the_redeploy_flag() {
        let views = [
            view("jellyfin/main", "host a;x", &[("upstream", "127.0.0.1")]),
            view("orphan", "host-b", &[("upstream", "127.0.0.1")]),
        ];
        let found = loopback_upstreams(&views);
        assert_eq!(
            found[0].fix.as_deref(),
            Some(
                "orca service create --action deploy --service 'jellyfin' --instance 'main' \
                 --host 'host a;x' --loopback-publish"
            )
        );
        assert_eq!(found[1].fix, None);
    }

    #[test]
    fn the_key_keeps_two_providers_main_instances_apart() {
        assert_eq!(key("syncthing", "main"), "syncthing/main");
        assert_ne!(key("syncthing", "main"), key("audiobookshelf", "main"));
        // Whitespace is not part of an identity.
        assert_eq!(key(" syncthing ", " main "), "syncthing/main");
    }

    #[test]
    fn a_key_round_trips_and_an_instance_may_contain_a_separator() {
        assert_eq!(split_key("syncthing/main"), Some(("syncthing", "main")));
        // Split on the FIRST separator: the provider never contains one, an
        // instance name might.
        assert_eq!(split_key("syncthing/site/a"), Some(("syncthing", "site/a")));
        // Degenerate keys are not instances.
        assert_eq!(split_key("syncthing"), None);
        assert_eq!(split_key("/main"), None);
        assert_eq!(split_key("syncthing/"), None);
    }
}
