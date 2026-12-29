use std::collections::HashMap;

use anyhow::Result;
use derive_tool::orca_tool;
use plugin_toolkit::endpoint_resource;
use rusqlite::Connection;

use crate::service_endpoint::Endpoint;

#[endpoint_resource(
    plugin = "service.instance",
    lww = "updated_at",
    skip = "list, detail, delete"
)]
pub struct ServiceInstanceRow {
    pub name: String,
    pub host: String,
    pub runtime: String,
    pub method: String,
    #[secret]
    pub credential: Option<String>,
    pub enabled: bool,
}

const PROVIDER: &str = "service.instance";

pub fn credential(key: &str) -> Result<Option<utils::secret::Secret<String>>> {
    plugin_toolkit::secrets::get(
        plugin_toolkit::secrets::scoped_name(PROVIDER, key, "credential")?.as_str(),
    )
}

#[must_use]
pub fn key(provider: &str, instance: &str) -> String {
    format!("{}/{}", provider.trim(), instance.trim())
}

#[must_use]
pub fn split_key(key: &str) -> Option<(&str, &str)> {
    let (provider, instance) = key.split_once('/')?;
    (!provider.is_empty() && !instance.is_empty()).then_some((provider, instance))
}

pub fn instances_of(provider: &str) -> Result<Vec<EndpointRow>> {
    Ok(endpoint_db::list()?
        .into_iter()
        .filter(|r| r.enabled)
        .filter(|r| split_key(&r.name).is_some_and(|(p, _)| p == provider))
        .collect())
}

#[derive::orca_struct(no_clone)]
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

#[derive::orca_struct(args, no_clone)]
#[orca(default)]
pub struct ServiceInstanceListArgs {
    #[arg(long)]
    #[orca(description = "Max instances to return this page (clamped to [1, 200]; default 50).")]
    pub limit: Option<u32>,
    #[arg(long)]
    #[orca(
        description = "Opaque cursor from a previous page's `nextCursor`. Omit for the first page."
    )]
    pub cursor: Option<String>,
}

#[derive::orca_struct(default, no_clone)]
#[orca(default)]
pub struct ServiceInstanceListOutput {
    pub endpoints: Vec<ServiceInstanceView>,
    #[orca(skip_if_none)]
    pub next_cursor: Option<String>,
    #[orca(skip_if_none)]
    pub total: Option<u64>,
}

#[orca_tool(
    id = "77bf7c5c-0ebd-7421-8bba-590dbcb4b4fc",
    domain = "service.instance",
    verb = "list",
    description = "List registered service instances with their typed endpoints."
)]
fn service_instance_list(
    args: ServiceInstanceListArgs,
    _ctx: &contract::ToolCtx,
) -> Result<ServiceInstanceListOutput> {
    let params = contract::paging::PageParams {
        limit: args.limit,
        cursor: args.cursor,
    };
    let page = contract::paging::Page::from_slice(db::pool::Db::process().read(views)?, &params);
    Ok(ServiceInstanceListOutput {
        endpoints: page.items,
        next_cursor: page.next_cursor,
        total: page.total,
    })
}

#[derive::orca_struct(args, no_clone, no_default)]
pub struct ServiceInstanceDetailArgs {
    #[arg(long)]
    #[orca(description = "Instance id or `<provider>/<instance>` name.")]
    #[arg(help = "Instance id or `<provider>/<instance>` name")]
    pub name: String,
}

#[derive::orca_struct(no_clone)]
pub struct ServiceInstanceDetailOutput {
    pub endpoint: ServiceInstanceView,
}

#[orca_tool(
    id = "834dc98f-e71c-75d4-9bde-a9935ea5a325",
    domain = "service.instance",
    verb = "detail",
    description = "Show one service instance with its typed endpoints."
)]
fn service_instance_detail(
    args: ServiceInstanceDetailArgs,
    _ctx: &contract::ToolCtx,
) -> Result<ServiceInstanceDetailOutput> {
    let ServiceInstanceDetailArgs { name } = args;
    let key = name.trim();
    let endpoint = db::pool::Db::process()
        .read(views)?
        .into_iter()
        .find(|v| v.id == key || v.name == key)
        .ok_or_else(|| plugin_toolkit::runtime::missing_row_error("service.instance", &name))?;
    Ok(ServiceInstanceDetailOutput { endpoint })
}

pub async fn remove(ctx: &contract::ToolCtx, key: &str) -> Result<bool> {
    let Some((id, name)) = endpoint_db::find_key(key.trim())? else {
        return Ok(false);
    };
    crate::service_endpoint::delete_for_instance(ctx, &id).await?;
    endpoint_db::remove(&name)
}

#[derive::orca_struct(args, no_clone, no_default)]
pub struct ServiceInstanceDeleteArgs {
    #[arg(long)]
    #[orca(description = "Instance id or `<provider>/<instance>` name.")]
    #[arg(help = "Instance id or `<provider>/<instance>` name")]
    pub name: String,
}

#[derive::orca_struct(no_clone)]
pub struct ServiceInstanceDeleteOutput {
    pub name: String,
    pub changed: bool,
}

#[orca_tool(
    id = "d20aea4e-8460-75ea-9369-efca22303b9f",
    domain = "service.instance",
    verb = "delete",
    description = "Remove a service instance and its typed endpoints."
)]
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

#[derive::orca_struct(args, copy)]
#[orca(default)]
pub struct ServiceInstanceAuditArgs {}

#[derive::orca_struct(
    eq,
    no_clone,
    description = "A route of an orca-deployed instance that reaches it over loopback. Core binds publishes to the LAN, so its workload must be redeployed with `fix`."
)]
pub struct LoopbackUpstream {
    pub instance: String,
    pub host: String,
    pub route_kind: String,
    pub route_value: String,
    #[orca(optional)]
    pub route_port: Option<u16>,
    #[orca(optional)]
    pub fix: Option<String>,
}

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

#[derive::orca_struct(default, no_clone)]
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

#[orca_tool(
    id = "58c58f4f-cc6c-7868-ad90-b62f1b55fc13",
    domain = "service.instance",
    verb = "audit",
    role = "any",
    description = "Report the routes of orca-deployed service instances that point at loopback. Read-only: it changes no route and no workload."
)]
fn service_instance_audit(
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
                ("jellyfin/main".to_owned(), "127.0.0.1".to_owned()),
                ("plex/main".to_owned(), "localhost".to_owned()),
                ("plex/main".to_owned(), "::1".to_owned()),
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
        assert_eq!(key(" syncthing ", " main "), "syncthing/main");
    }

    #[test]
    fn a_key_round_trips_and_an_instance_may_contain_a_separator() {
        assert_eq!(split_key("syncthing/main"), Some(("syncthing", "main")));
        assert_eq!(split_key("syncthing/site/a"), Some(("syncthing", "site/a")));
        assert_eq!(split_key("syncthing"), None);
        assert_eq!(split_key("/main"), None);
        assert_eq!(split_key("syncthing/"), None);
    }

    struct InstanceVault;

    #[async_trait::async_trait]
    impl contract::secrets_backend::SecretsBackend for InstanceVault {
        fn name(&self) -> &'static str {
            "instance-test-vault"
        }
        async fn resolve(&self, ref_path: &str) -> Result<String> {
            Ok(format!("value-of:{ref_path}"))
        }
        async fn schemes(&self) -> Vec<String> {
            vec!["op".to_owned()]
        }
        async fn ref_scope(&self, ref_path: &str) -> Result<Vec<String>> {
            Ok(vec![ref_path.to_owned()])
        }
    }

    #[test]
    fn an_instance_credential_is_bound_under_its_provider_instance_key() {
        let dir = tempfile::tempdir().unwrap();
        db::with_thread_db_path(&dir.path().join("t.db"), || {
            drop(db::open_default().unwrap());
            contract::secrets_backend::register_provider(std::sync::Arc::new(InstanceVault))
                .unwrap();
            let row = EndpointRow {
                name: "ollama/main".into(),
                host: String::new(),
                runtime: String::new(),
                method: String::new(),
                credential: Some("op://orca/ollama/key".into()),
                routes: plugin_toolkit::route::Routes::default(),
                enabled: true,
            };
            endpoint_db::insert(&row).unwrap();
            endpoint_db::store_secrets(&row).unwrap();
            let conn = db::open_default().unwrap();
            let stored: (String, String) = conn
                .query_row(
                    "SELECT backend, ref_path FROM secrets WHERE name = ?1",
                    ["service.instance.ollama.main.credential"],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .unwrap();
            assert_eq!(
                stored,
                (
                    "instance-test-vault".to_owned(),
                    "op://orca/ollama/key".to_owned()
                )
            );
            assert_eq!(
                credential("ollama/main").unwrap().unwrap().expose_secret(),
                "value-of:op://orca/ollama/key"
            );
            assert!(endpoint_db::remove("ollama/main").unwrap());
            assert!(credential("ollama/main").unwrap().is_none());
            assert!(contract::secrets_backend::deregister_provider(
                "instance-test-vault"
            ));
        });
    }
}
