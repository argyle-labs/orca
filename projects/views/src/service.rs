use derive_tool::orca_tool;

use crate::args::{NoViewArgs, ServiceIdArgs};
use crate::build::{
    TOP_ATTENTION, Trouble, addr, attention, fact, headline, id_of, link, of_ref, reference,
    status, target, txt, word, worst,
};
use crate::model::{
    Attention, DestinationKind, HealthLevel, Ref, RefKind, SeamKind, ServiceCollection,
    ServiceItem, ServiceList, ServiceRow, ServiceSection, ServiceSectionLink, ServiceView, Tone,
    Wording,
};
use crate::source::{ServiceInstance, ServiceInstances, SourceRoute, fetch};

#[derive(Debug, Clone, Copy, serde::Serialize)]
struct Paging {
    limit: u32,
}

const PAGE: Paging = Paging { limit: 500 };

const fn health_of(s: &ServiceInstance) -> HealthLevel {
    if s.enabled {
        HealthLevel::Ok
    } else {
        HealthLevel::Unknown
    }
}

fn where_it_runs(s: &ServiceInstance) -> Wording {
    let runtime = if s.runtime.is_empty() {
        "service"
    } else {
        &s.runtime
    };
    if s.host.is_empty() {
        txt(runtime)
    } else {
        vec![
            word(&format!("{runtime} on ")),
            of_ref(&reference(
                RefKind::System,
                &format!("host:{}", s.host),
                &s.host,
            )),
        ]
    }
}

fn route_text(r: &SourceRoute) -> Wording {
    let mut value = r.value.clone();
    if let Some(port) = r.port {
        value = format!("{value}:{port}");
    }
    if let Some(path) = &r.path {
        value.push_str(path);
    }
    vec![addr(&value)]
}

fn disabled(s: &ServiceInstance, r: &Ref) -> Option<Attention> {
    (!s.enabled).then(|| {
        attention(
            &format!("service:{}:disabled", s.id),
            Trouble {
                health: HealthLevel::Warn,
                title: vec![of_ref(r), word(" is disabled")],
                cause: txt(
                    "orca does not manage a disabled service: it is not deployed, backed up or kept reachable.",
                ),
                remedies: vec![link(
                    &format!("{}:open", s.id),
                    "Open the service",
                    vec![word("Open "), of_ref(r)],
                    target(DestinationKind::Service, Some(r.id)),
                )],
            },
            target(DestinationKind::Service, Some(r.id)),
        )
    })
}

#[must_use]
pub(crate) fn list(instances: &ServiceInstances) -> ServiceList {
    let services: Vec<ServiceRow> = instances
        .endpoints
        .iter()
        .map(|s| ServiceRow {
            service: reference(RefKind::Service, &s.id, &s.name),
            summary: where_it_runs(s),
            health: health_of(s),
            headline: txt(if s.enabled { "managed" } else { "disabled" }),
        })
        .collect();
    let mut found: Vec<Attention> = instances
        .endpoints
        .iter()
        .filter_map(|s| disabled(s, &reference(RefKind::Service, &s.id, &s.name)))
        .collect();
    let count = found.len();
    let health = worst(found.iter().map(|a| a.health));
    found.truncate(TOP_ATTENTION);
    ServiceList {
        health,
        headline: headline(count, &format!("{} services, all managed", services.len())),
        attention: found,
        services,
        actions: Vec::new(),
    }
}

#[must_use]
pub(crate) fn view(s: &ServiceInstance) -> ServiceView {
    let r = reference(RefKind::Service, &s.id, &s.name);
    let placement = ServiceSection {
        id: id_of(&format!("{}:placement", s.id)),
        seam: SeamKind::Placement,
        title: "Placement".to_owned(),
        providers: Vec::new(),
        health: health_of(s),
        facts: vec![
            fact("where", "Runs as", where_it_runs(s)),
            fact(
                "enabled",
                "Managed",
                txt(if s.enabled { "yes" } else { "disabled" }),
            ),
        ],
        collections: Vec::new(),
        remediation: None,
        actions: Vec::new(),
        link: None,
    };
    let routes = ServiceSection {
        id: id_of(&format!("{}:routes", s.id)),
        seam: SeamKind::Routes,
        title: "Routes".to_owned(),
        providers: Vec::new(),
        health: HealthLevel::Ok,
        facts: Vec::new(),
        collections: vec![ServiceCollection {
            id: id_of(&format!("{}:routes:list", s.id)),
            title: "Routes".to_owned(),
            items: s
                .routes
                .iter()
                .enumerate()
                .map(|(i, route)| ServiceItem {
                    id: id_of(&format!("{}:route:{i}", s.id)),
                    name: txt(&route.kind),
                    summary: route_text(route),
                    status: Some(if route.enabled.unwrap_or(true) {
                        status("enabled", Tone::Success)
                    } else {
                        status("disabled", Tone::Neutral)
                    }),
                    actions: Vec::new(),
                })
                .collect(),
            actions: Vec::new(),
        }],
        remediation: None,
        actions: Vec::new(),
        link: Some(ServiceSectionLink {
            label: "Open in routes".to_owned(),
            target: target(DestinationKind::Entity, Some(r.id)),
        }),
    };
    ServiceView {
        subtitle: where_it_runs(s),
        source: None,
        health: health_of(s),
        headline: headline(
            0,
            if s.enabled {
                "Managed by orca"
            } else {
                "Disabled"
            },
        ),
        attention: disabled(s, &r).into_iter().collect(),
        sections: vec![placement, routes],
        history: Vec::new(),
        actions: Vec::new(),
        service: r,
    }
}

#[orca_tool(
    id = "019b57d4-fca8-7813-9a2e-d198592082ce",
    domain = "service",
    verb = "overview",
    role = "admin",
    execute_gated = false,
    data_mutation = false,
    tool_calls = ["service.instance.list"],
    description = "Every service instance orca manages, where it runs and its first route."
)]
async fn service_overview_verb(
    _args: NoViewArgs,
    ctx: &contract::ToolCtx,
) -> anyhow::Result<ServiceList> {
    let instances: ServiceInstances = fetch("service.instance.list", &PAGE, ctx).await?;
    Ok(list(&instances))
}

#[orca_tool(
    id = "019b581e-8688-7a32-a75d-e7eb51158373",
    domain = "service",
    verb = "view",
    role = "admin",
    execute_gated = false,
    data_mutation = false,
    tool_calls = ["service.instance.list"],
    description = "One service: where it runs and its routes, by seam."
)]
async fn service_view_verb(
    args: ServiceIdArgs,
    ctx: &contract::ToolCtx,
) -> anyhow::Result<ServiceView> {
    let instances: ServiceInstances = fetch("service.instance.list", &PAGE, ctx).await?;
    instances
        .endpoints
        .iter()
        .find(|s| id_of(&s.id) == args.service_id)
        .map(view)
        .ok_or_else(|| contract::OrcaError::not_found("This service is not in this fleet").into())
}

#[cfg(test)]
mod tests {
    use crate::source::ServiceInstances;

    #[test]
    fn a_service_shows_where_it_runs_and_its_routes() {
        let instances: ServiceInstances = serde_json::from_str(r#"{"endpoints":[{"id":"0193a6f0-0000-7000-8000-0000000000c1","name":"adguard/node","host":"node","runtime":"lxc","routes":[{"kind":"lan","value":"192.0.2.5","port":80,"enabled":true}],"enabled":true}]}"#).unwrap();
        let list = super::list(&instances);
        assert_eq!(list.services.len(), 1);
        let view = super::view(&instances.endpoints[0]);
        assert_eq!(view.sections.len(), 2);
        assert_eq!(view.sections[1].collections[0].items.len(), 1);
    }
}
