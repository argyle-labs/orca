use std::collections::HashMap;

use anyhow::Result;
use rusqlite::Connection;

use crate::service_endpoint::Endpoint;

#[orca::object(table(
    plugin = "service.instance",
    lww = "updated_at",
    skip = "list, detail, delete"
))]
pub struct ServiceInstanceRow {
    pub name: String,
    pub host: String,
    pub runtime: String,
    pub method: String,
    pub enabled: bool,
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

pub fn instances_of(provider: &str) -> Result<Vec<ServiceInstanceRow>> {
    Ok(endpoint_db::list()?
        .into_iter()
        .filter(|r| r.enabled)
        .filter(|r| split_key(&r.name).is_some_and(|(p, _)| p == provider))
        .collect())
}

#[orca::object(no_clone)]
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

#[orca::object(args, no_clone)]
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

pub async fn remove(ctx: &contract::ToolCtx, key: &str) -> Result<bool> {
    let Some((id, name)) = endpoint_db::find_key(key.trim())? else {
        return Ok(false);
    };
    crate::service_endpoint::delete_for_instance(ctx, &id).await?;
    endpoint_db::remove(&name)
}

#[orca::object(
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

const AUDIT: &str = "service-instance-loopback";

fn audit_findings() -> utils::BoxFuture<'static, Result<Vec<contract::diagnostics::Finding>>> {
    Box::pin(async {
        let conn = db::open_default()?;
        Ok(loopback_upstreams(&views(&conn)?)
            .into_iter()
            .map(|u| contract::diagnostics::Finding {
                id: format!("{}:{}", u.instance, u.route_value),
                provider: AUDIT.to_owned(),
                severity: contract::diagnostics::Severity::Warn,
                title: format!("{} routes to loopback on {}", u.instance, u.host),
                detail: u.fix.map_or_else(
                    || {
                        format!(
                            "route {} {} points at loopback",
                            u.route_kind, u.route_value
                        )
                    },
                    |fix| {
                        format!(
                            "route {} {} points at loopback; run `{fix}`",
                            u.route_kind, u.route_value
                        )
                    },
                ),
                repair: None,
            })
            .collect())
    })
}

pub fn register_audit() {
    contract::diagnostics::register_audit(AUDIT, audit_findings);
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
}
