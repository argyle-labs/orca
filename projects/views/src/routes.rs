use std::collections::BTreeMap;

use contract::ToolCtx;
use derive_tool::orca_tool;
use system_services::service_instance::ServiceInstanceView;
use tool_registry::NoArgs;
use utils::route::{Route, RouteKind};

use crate::args::EntityArgs;
use crate::build::{
    Concern, TOP_ATTENTION, attention, grouped, headline, health_of, manual, of_ref, status,
    target, txt, word,
};
use crate::model::{
    Attention, ContextColumn, DestinationKind, EntityRoutes, ItemKey, ProviderHealth, Realization,
    RealizationContext, Ref, RefKind, RouteIndex, RouteRow, RouteSummary, Tone,
};
use crate::source::{Member, subject, system_ref};

type Realizers = BTreeMap<String, Vec<String>>;

const fn context_of(kind: RouteKind) -> Option<RealizationContext> {
    match kind {
        RouteKind::Fqdn => Some(RealizationContext::InternalDns),
        RouteKind::PublicFqdn => Some(RealizationContext::PublicDns),
        RouteKind::TailscaleFqdn => Some(RealizationContext::TailnetDns),
        RouteKind::LanV4
        | RouteKind::LanV6
        | RouteKind::TailscaleV4
        | RouteKind::TailscaleV6
        | RouteKind::Unix => None,
    }
}

const fn context_label(c: RealizationContext) -> &'static str {
    match c {
        RealizationContext::InternalDns => "Internal DNS",
        RealizationContext::PublicDns => "Public DNS",
        RealizationContext::TailnetDns => "Tailnet DNS",
    }
}

fn realizations(kind: RouteKind, caps: &Realizers) -> Vec<Realization> {
    let Some(context) = context_of(kind) else {
        return Vec::new();
    };
    caps.get(kind.as_str())
        .filter(|p| !p.is_empty())
        .map_or_else(
            || {
                vec![Realization {
                    context,
                    provider: None,
                    status: status("no realizer", Tone::Warning),
                    detail: txt(&format!(
                        "No plugin realizes {} routes, so nothing publishes this one.",
                        kind.label()
                    )),
                }]
            },
            |providers| {
                providers
                    .iter()
                    .map(|p| Realization {
                        context,
                        provider: Some(p.clone()),
                        status: status("realizer registered", Tone::Neutral),
                        detail: txt(
                            "orca does not record yet whether this realizer has published it.",
                        ),
                    })
                    .collect()
            },
        )
}

fn row_of(entity: &ItemKey, r: &Route, caps: &Realizers) -> Option<RouteRow> {
    let kind = r.route_kind()?;
    Some(RouteRow {
        key: entity.under(&format!("{}:{}", kind.as_str(), r.value)),
        kind,
        kind_label: kind.label().to_owned(),
        scheme: r.scheme.clone(),
        value: r.value.clone(),
        port: r.port,
        path: r.path.clone(),
        enabled: r.enabled,
        realizations: realizations(kind, caps),
    })
}

fn unrealized(entity: &Ref, rows: &[RouteRow], ctx: &ToolCtx) -> Vec<Attention> {
    rows.iter()
        .filter(|r| r.enabled && r.realizations.iter().any(|x| x.provider.is_none()))
        .map(|r| {
            let finding = Concern {
                key: r.key.under("unrealized"),
                health: crate::model::HealthLevel::Warn,
                title: vec![
                    word(&format!("The {} of ", r.kind_label)),
                    of_ref(entity),
                    word(" is not published"),
                ],
                remedy: manual(
                    "How to publish it",
                    &format!("No installed plugin realizes {} routes.", r.kind_label),
                    &[(
                        "Install a realizer",
                        "Install a plugin that publishes this kind of name, such as a DNS or proxy plugin.",
                    )],
                ),
            };
            attention(&finding, target(DestinationKind::Entity, Some(entity.id)), ctx)
        })
        .collect()
}

#[must_use]
pub(crate) fn entity(
    s: &ServiceInstanceView,
    roster: &[Member],
    caps: &Realizers,
    ctx: &ToolCtx,
) -> Option<EntityRoutes> {
    let r = subject(RefKind::Service, &s.id, &s.name)?;
    let key = ItemKey::entity(r.id);
    let routes: Vec<RouteRow> = s
        .routes
        .iter()
        .filter_map(|x| row_of(&key, x, caps))
        .collect();
    let mut found = unrealized(&r, &routes, ctx);
    let count = found.len();
    let health = health_of(&found);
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
    Some(EntityRoutes {
        summary: RouteSummary {
            parent: system_ref(roster, &s.host),
            health,
            headline: headline(count, &crate::build::count(routes.len(), "route", "routes")),
            primary: crate::home::paths(&s.routes)
                .first()
                .map(|p| p.url().to_owned()),
            entity: r,
        },
        attention: found,
        contexts: contexts
            .into_iter()
            .map(|c| ContextColumn {
                context: c,
                label: context_label(c).to_owned(),
            })
            .collect(),
        routes,
    })
}

#[must_use]
pub(crate) fn index(
    instances: &[ServiceInstanceView],
    roster: &[Member],
    caps: &Realizers,
    ctx: &ToolCtx,
) -> RouteIndex {
    let views: Vec<EntityRoutes> = instances
        .iter()
        .filter(|s| !s.routes.is_empty())
        .filter_map(|s| entity(s, roster, caps, ctx))
        .collect();
    let mut found: Vec<Attention> = views.iter().flat_map(|v| v.attention.clone()).collect();
    let count = found.len();
    let health = health_of(&found);
    found.truncate(TOP_ATTENTION);
    let mut providers: BTreeMap<&str, Vec<String>> = BTreeMap::new();
    for (kind, names) in caps {
        let label = RouteKind::parse(kind).map_or_else(|| kind.clone(), |k| k.label().to_owned());
        for n in names {
            providers.entry(n).or_default().push(label.clone());
        }
    }
    RouteIndex {
        health,
        headline: headline(count, "Every name has a realizer"),
        attention: found,
        breakdown: vec![grouped(
            "by-kind",
            "Routes by kind",
            views
                .iter()
                .flat_map(|v| v.routes.iter().map(|r| r.kind.label())),
        )],
        providers: providers
            .into_iter()
            .map(|(name, kinds)| ProviderHealth {
                key: ItemKey::of(&["realizer", name]),
                name: name.to_owned(),
                realizes: kinds,
            })
            .collect(),
        entities: views.into_iter().map(|v| v.summary).collect(),
    }
}

async fn inputs(ctx: &ToolCtx) -> anyhow::Result<(Vec<ServiceInstanceView>, Vec<Member>)> {
    tokio::try_join!(
        crate::source::fetch_all::<_, system_services::service_instance::ServiceInstanceListOutput>(
            "service.instance.list",
            &crate::source::NoFilter {},
            ctx,
        ),
        crate::source::roster(ctx),
    )
}

#[orca_tool(
    id = "019b5816-440a-747f-aa27-a8265f8cbf0a",
    domain = "route",
    verb = "overview",
    role = "admin",
    execute_gated = false,
    data_mutation = false,
    tool_calls = ["service.instance.list", "system.list"],
    description = "Every entity with routes and its default address, routes counted by kind, and the realizers registered for each kind."
)]
async fn route_overview_verb(_args: NoArgs, ctx: &ToolCtx) -> anyhow::Result<RouteIndex> {
    let (instances, roster) = inputs(ctx).await?;
    Ok(index(
        &instances,
        &roster,
        &route::capabilities().kinds,
        ctx,
    ))
}

#[orca_tool(
    id = "019b5818-6525-7ca8-82d1-e9665fda8282",
    domain = "route",
    verb = "view",
    role = "admin",
    execute_gated = false,
    data_mutation = false,
    tool_calls = ["service.instance.list", "system.list"],
    description = "One entity's routes, each with the realizers that can publish it."
)]
async fn route_view_verb(args: EntityArgs, ctx: &ToolCtx) -> anyhow::Result<EntityRoutes> {
    let (instances, roster) = inputs(ctx).await?;
    instances
        .iter()
        .find(|s| crate::source::v7(&s.id) == Some(args.entity_id))
        .and_then(|s| entity(s, &roster, &route::capabilities().kinds, ctx))
        .ok_or_else(|| {
            contract::OrcaError::not_found("This entity has no routes in this fleet").into()
        })
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use system_services::service_instance::ServiceInstanceView;

    const SAMPLE: &str = r#"[{"id":"0193a6f0-0000-7000-8000-0000000000c1","name":"jellyfin/frigg","host":"frigg","runtime":"lxc","method":"lxc","routes":[{"kind":"fqdn","scheme":"https","value":"jellyfin.example.net","enabled":true},{"kind":"lan_v4","scheme":"http","value":"192.0.2.5","port":8096,"enabled":true}],"enabled":true,"endpoints":[]},{"id":"0193a6f0-0000-7000-8000-0000000000c2","name":"bare","host":"","runtime":"","method":"","routes":[],"enabled":true,"endpoints":[]}]"#;

    #[test]
    fn a_name_without_a_realizer_needs_attention() {
        let ctx = tool_registry::test_ctx();
        let instances: Vec<ServiceInstanceView> = serde_json::from_str(SAMPLE).unwrap();
        let view = super::entity(&instances[0], &[], &BTreeMap::new(), &ctx).unwrap();
        assert_eq!(view.routes.len(), 2);
        assert_eq!(view.attention.len(), 1);
        assert!(view.routes[1].realizations.is_empty());
        let caps = BTreeMap::from([("fqdn".to_owned(), vec!["adguard".to_owned()])]);
        let realized = super::entity(&instances[0], &[], &caps, &ctx).unwrap();
        assert!(realized.attention.is_empty());
        assert_eq!(realized.contexts.len(), 1);
        assert!(realized.summary.parent.is_none());
    }

    #[test]
    fn the_index_lists_only_entities_with_routes_and_their_default_address() {
        let instances: Vec<ServiceInstanceView> = serde_json::from_str(SAMPLE).unwrap();
        let index = super::index(
            &instances,
            &[],
            &BTreeMap::new(),
            &tool_registry::test_ctx(),
        );
        assert_eq!(index.entities.len(), 1);
        assert_eq!(
            index.entities[0].primary.as_deref(),
            Some("https://jellyfin.example.net")
        );
    }
}
