use std::collections::BTreeMap;

use derive_tool::orca_tool;
use uuid::Uuid;

use crate::args::{EntityArgs, NoViewArgs};
use crate::build::{
    TOP_ATTENTION, Trouble, attention, headline, id_of, link, of_ref, reference, status, target,
    tile, txt, word, worst,
};
use crate::home::primary;
use crate::model::{
    Attention, ContextColumn, DestinationKind, EntityRoutes, HealthLevel, ProviderHealth,
    Realization, RealizationContext, Ref, RefKind, RouteFields, RouteIndex, RouteIndexRow,
    RouteInput, RouteKindOption, RouteRow, Tone,
};
use crate::source::{Instances, Roster, ServiceInstance, ServiceInstances, SourceRoute, fetch};

#[derive(Debug, Clone, Copy, serde::Serialize)]
struct Paging {
    limit: u32,
}

const PAGE: Paging = Paging { limit: 500 };

const KINDS: [(&str, &str); 7] = [
    ("fqdn", "Name"),
    ("public_fqdn", "Public name"),
    ("tailscale_fqdn", "Tailscale name"),
    ("lan_v4", "LAN IPv4"),
    ("lan_v6", "LAN IPv6"),
    ("tailscale_v4", "Tailscale IPv4"),
    ("tailscale_v6", "Tailscale IPv6"),
];

fn kind_label(kind: &str) -> String {
    KINDS
        .iter()
        .find(|(k, _)| *k == kind)
        .map_or_else(|| kind.replace('_', " "), |(_, l)| (*l).to_owned())
}

fn context_of(kind: &str) -> Option<RealizationContext> {
    match kind {
        "fqdn" => Some(RealizationContext::InternalDns),
        "public_fqdn" => Some(RealizationContext::PublicDns),
        "tailscale_fqdn" => Some(RealizationContext::TailnetDns),
        _ => None,
    }
}

const fn context_label(c: RealizationContext) -> &'static str {
    match c {
        RealizationContext::InternalDns => "Internal DNS",
        RealizationContext::PublicDns => "Public DNS",
        RealizationContext::TailnetDns => "Tailnet DNS",
        RealizationContext::Proxy => "Proxy",
        RealizationContext::Router => "Router",
    }
}

fn provider_ref(name: &str) -> Ref {
    reference(RefKind::Provider, &format!("realizer:{name}"), name)
}

fn realizations(
    key: &str,
    r: &SourceRoute,
    caps: &BTreeMap<String, Vec<String>>,
) -> Vec<Realization> {
    let Some(context) = context_of(&r.kind) else {
        return Vec::new();
    };
    caps.get(&r.kind).filter(|p| !p.is_empty()).map_or_else(
        || {
            vec![Realization {
                id: id_of(&format!("{key}:none")),
                context,
                provider: None,
                status: status("no realizer", Tone::Warning),
                detail: txt(&format!(
                    "No plugin realizes {} routes, so nothing publishes this one.",
                    kind_label(&r.kind)
                )),
            }]
        },
        |providers| {
            providers
                .iter()
                .map(|p| Realization {
                    id: id_of(&format!("{key}:{p}")),
                    context,
                    provider: Some(provider_ref(p)),
                    status: status("realizer registered", Tone::Neutral),
                    detail: txt("orca does not record yet whether this realizer has published it."),
                })
                .collect()
        },
    )
}

fn row_of(
    s: &ServiceInstance,
    i: usize,
    r: &SourceRoute,
    caps: &BTreeMap<String, Vec<String>>,
) -> RouteRow {
    let key = format!("{}:route:{i}", s.id);
    RouteRow {
        route: RouteFields {
            kind: r.kind.clone(),
            scheme: r.scheme.clone(),
            value: r.value.clone(),
            port: r.port.map(i64::from),
            path: r.path.clone(),
            enabled: r.enabled.unwrap_or(true),
            register: false,
            source: None,
            last_seen_at: None,
        },
        id: id_of(&key),
        kind_label: kind_label(&r.kind),
        realizations: realizations(&key, r, caps),
    }
}

fn unrealized(entity: &Ref, rows: &[RouteRow]) -> Vec<Attention> {
    rows.iter()
        .filter(|r| r.route.enabled)
        .filter(|r| r.realizations.iter().any(|x| x.provider.is_none()))
        .map(|r| {
            attention(
                &format!("route:{}:unrealized", r.id),
                Trouble {
                    health: HealthLevel::Warn,
                    title: vec![
                        word(&format!("The {} of ", r.kind_label.to_lowercase())),
                        of_ref(entity),
                        word(" is not published"),
                    ],
                    cause: txt(&format!(
                        "No installed plugin realizes {} routes.",
                        r.kind_label
                    )),
                    remedies: vec![link(
                        &format!("{}:plugins", r.id),
                        "Open plugins",
                        txt("Open plugins to install a realizer"),
                        target(DestinationKind::Plugins, None),
                    )],
                },
                target(DestinationKind::Entity, Some(entity.id)),
            )
        })
        .collect()
}

fn parent_of(s: &ServiceInstance) -> Option<Ref> {
    (!s.host.is_empty()).then(|| reference(RefKind::System, &format!("host:{}", s.host), &s.host))
}

#[must_use]
pub(crate) fn entity(s: &ServiceInstance, caps: &BTreeMap<String, Vec<String>>) -> EntityRoutes {
    let r = reference(RefKind::Service, &s.id, &s.name);
    let routes: Vec<RouteRow> = s
        .routes
        .iter()
        .enumerate()
        .map(|(i, x)| row_of(s, i, x, caps))
        .collect();
    let mut found = unrealized(&r, &routes);
    let count = found.len();
    let health = worst(found.iter().map(|a| a.health));
    found.truncate(TOP_ATTENTION);
    let mut contexts: Vec<RealizationContext> = Vec::new();
    for c in routes
        .iter()
        .flat_map(|x| x.realizations.iter().map(|y| y.context))
    {
        if !contexts.contains(&c) {
            contexts.push(c);
        }
    }
    EntityRoutes {
        kind_label: "Service".to_owned(),
        parent: parent_of(s),
        health,
        headline: headline(
            count,
            &match routes.len() {
                1 => "1 route".to_owned(),
                n => format!("{n} routes"),
            },
        ),
        attention: found,
        contexts: contexts
            .into_iter()
            .map(|c| ContextColumn {
                context: c,
                label: context_label(c).to_owned(),
            })
            .collect(),
        routes,
        route_kinds: KINDS
            .iter()
            .map(|(k, l)| RouteKindOption {
                kind: (*k).to_owned(),
                label: (*l).to_owned(),
                defaults: RouteInput {
                    route: RouteFields {
                        kind: (*k).to_owned(),
                        enabled: true,
                        ..RouteFields::default()
                    },
                    ..RouteInput::default()
                },
            })
            .collect(),
        actions: Vec::new(),
        entity: r,
    }
}

fn this_system(roster: &Roster) -> Ref {
    roster.members.iter().find(|m| m.is_local()).map_or_else(
        || reference(RefKind::System, "system:local", "this system"),
        |m| reference(RefKind::System, &m.id, &m.label),
    )
}

#[must_use]
pub(crate) fn index(
    instances: &ServiceInstances,
    caps: &BTreeMap<String, Vec<String>>,
    roster: &Roster,
) -> RouteIndex {
    let views: Vec<EntityRoutes> = instances
        .endpoints
        .iter()
        .filter(|s| !s.routes.is_empty())
        .map(|s| entity(s, caps))
        .collect();
    let mut found: Vec<Attention> = views.iter().flat_map(|v| v.attention.clone()).collect();
    let count = found.len();
    let health = worst(found.iter().map(|a| a.health));
    found.truncate(TOP_ATTENTION);
    let host = this_system(roster);
    let mut providers: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for (kind, names) in caps {
        for n in names {
            providers
                .entry(n.clone())
                .or_default()
                .push(kind_label(kind));
        }
    }
    let total: usize = views.iter().map(|v| v.routes.len()).sum();
    RouteIndex {
        health,
        headline: headline(count, "Every name has a realizer"),
        tiles: vec![
            tile("entities", "With routes", views.len(), HealthLevel::Ok),
            tile("routes", "Routes", total, HealthLevel::Ok),
            tile("realizers", "Realizers", providers.len(), HealthLevel::Ok),
        ],
        attention: found,
        providers: providers
            .into_iter()
            .map(|(name, kinds)| ProviderHealth {
                id: id_of(&format!("realizer:{name}")),
                provider: provider_ref(&name),
                role: format!("Realizes {}", kinds.join(", ")),
                host: host.clone(),
                health: HealthLevel::Ok,
                detail: txt("Registered with orca"),
                actions: Vec::new(),
            })
            .collect(),
        entities: views
            .iter()
            .zip(instances.endpoints.iter().filter(|s| !s.routes.is_empty()))
            .map(|(v, s)| RouteIndexRow {
                entity: v.entity.clone(),
                kind_label: v.kind_label.clone(),
                parent: v.parent.clone(),
                health: v.health,
                headline: v.headline.clone(),
                primary: primary(&s.routes).unwrap_or_default(),
                routes: i64::try_from(v.routes.len()).unwrap_or(i64::MAX),
            })
            .collect(),
    }
}

#[orca_tool(
    id = "019b5816-440a-747f-aa27-a8265f8cbf0a",
    domain = "route",
    verb = "index",
    role = "admin",
    execute_gated = false,
    data_mutation = false,
    tool_calls = ["service.instance.list", "system.list"],
    description = "Every entity with routes, its default path, and the realizers registered for each route kind."
)]
async fn route_index_verb(
    _args: NoViewArgs,
    ctx: &contract::ToolCtx,
) -> anyhow::Result<RouteIndex> {
    let instances: ServiceInstances = fetch("service.instance.list", &PAGE, ctx).await?;
    let roster: Roster = fetch("system.list", &Instances { instances: true }, ctx).await?;
    Ok(index(&instances, &route::capabilities().kinds, &roster))
}

#[orca_tool(
    id = "019b5818-6525-7ca8-82d1-e9665fda8282",
    domain = "route",
    verb = "view",
    role = "admin",
    execute_gated = false,
    data_mutation = false,
    tool_calls = ["service.instance.list"],
    description = "One entity's routes, each with the realizers that can publish it."
)]
async fn route_view_verb(
    args: EntityArgs,
    ctx: &contract::ToolCtx,
) -> anyhow::Result<EntityRoutes> {
    let instances: ServiceInstances = fetch("service.instance.list", &PAGE, ctx).await?;
    let wanted: Uuid = args.entity_id;
    instances
        .endpoints
        .iter()
        .find(|s| id_of(&s.id) == wanted)
        .map(|s| entity(s, &route::capabilities().kinds))
        .ok_or_else(|| {
            contract::OrcaError::not_found("This entity has no routes in this fleet").into()
        })
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use crate::source::{Roster, ServiceInstances};

    const SAMPLE: &str = r#"{"endpoints":[{"id":"0193a6f0-0000-7000-8000-0000000000c1","name":"jellyfin/frigg","host":"frigg","runtime":"lxc","routes":[{"kind":"fqdn","scheme":"https","value":"jellyfin.example.net","enabled":true},{"kind":"lan_v4","value":"192.0.2.5","port":8096,"enabled":true}],"enabled":true},{"id":"0193a6f0-0000-7000-8000-0000000000c2","name":"bare","routes":[],"enabled":true}]}"#;

    #[test]
    fn a_name_without_a_realizer_needs_attention() {
        let instances: ServiceInstances = serde_json::from_str(SAMPLE).unwrap();
        let view = super::entity(&instances.endpoints[0], &BTreeMap::new());
        assert_eq!(view.routes.len(), 2);
        assert_eq!(view.attention.len(), 1);
        assert!(view.routes[1].realizations.is_empty());
        let caps = BTreeMap::from([("fqdn".to_owned(), vec!["adguard".to_owned()])]);
        let realized = super::entity(&instances.endpoints[0], &caps);
        assert!(realized.attention.is_empty());
        assert_eq!(realized.contexts.len(), 1);
    }

    #[test]
    fn the_index_lists_only_entities_with_routes_and_their_default_path() {
        let instances: ServiceInstances = serde_json::from_str(SAMPLE).unwrap();
        let roster: Roster = serde_json::from_str(r#"{"members":[]}"#).unwrap();
        let index = super::index(&instances, &BTreeMap::new(), &roster);
        assert_eq!(index.entities.len(), 1);
        assert_eq!(index.entities[0].primary, "https://jellyfin.example.net");
    }
}
