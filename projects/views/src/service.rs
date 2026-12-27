use contract::ToolCtx;
use derive_tool::orca_tool;
use serde::Serialize;
use system_services::service_instance::ServiceInstanceView;
use tool_registry::NoArgs;

use crate::args::ServiceIdArgs;
use crate::build::{
    Concern, TOP_ATTENTION, attention, automatic, count, fact, grouped, headline, health_of, named,
    of_ref, status, target, txt, word,
};
use crate::model::{
    Attention, DestinationKind, HealthLevel, ItemKey, Ref, RefKind, RichText, SeamKind,
    ServiceList, ServiceRow, ServiceSection, ServiceView, Status, Tone,
};
use crate::source::{Member, subject, system_ref};

#[derive::orca_struct(serialize_only, no_schema, no_clone)]
#[serde(rename_all = "camelCase")]
struct Enable<'a> {
    name: &'a str,
    enabled: bool,
}

const fn health_of_service(s: &ServiceInstanceView) -> HealthLevel {
    if s.enabled {
        HealthLevel::Ok
    } else {
        HealthLevel::Warn
    }
}

fn state_of(s: &ServiceInstanceView) -> Status {
    if s.enabled {
        status("managed", Tone::Success)
    } else {
        status("turned off", Tone::Warning)
    }
}

fn where_it_runs(s: &ServiceInstanceView, roster: &[Member]) -> RichText {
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
            named(system_ref(roster, &s.host).as_ref(), &s.host),
        ]
    }
}

fn turned_off(s: &ServiceInstanceView, r: &Ref, ctx: &ToolCtx) -> Option<Attention> {
    (!s.enabled).then(|| {
        let finding = Concern {
            key: ItemKey::entity(r.id).under("off"),
            health: HealthLevel::Warn,
            title: vec![of_ref(r), word(" is turned off")],
            remedy: automatic(
                "Turn it back on",
                "orca does not deploy, back up or keep a turned-off service reachable.",
                "service.instance.update",
                &Enable {
                    name: &s.name,
                    enabled: true,
                },
            ),
        };
        attention(&finding, target(DestinationKind::Service, Some(r.id)), ctx)
    })
}

#[must_use]
pub(crate) fn list(
    instances: &[ServiceInstanceView],
    roster: &[Member],
    ctx: &ToolCtx,
) -> ServiceList {
    let named: Vec<(&ServiceInstanceView, Ref)> = instances
        .iter()
        .filter_map(|s| subject(RefKind::Service, &s.id, &s.name).map(|r| (s, r)))
        .collect();
    let mut found: Vec<Attention> = named
        .iter()
        .filter_map(|(s, r)| turned_off(s, r, ctx))
        .collect();
    let found_count = found.len();
    let health = health_of(&found);
    found.truncate(TOP_ATTENTION);
    ServiceList {
        health,
        headline: headline(
            found_count,
            &format!("{}, all managed", count(named.len(), "service", "services")),
        ),
        attention: found,
        breakdown: vec![
            grouped(
                "by-runtime",
                "By runtime",
                named.iter().map(|(s, _)| s.runtime.as_str()),
            ),
            grouped(
                "by-system",
                "By system",
                named.iter().map(|(s, _)| s.host.as_str()),
            ),
        ],
        services: named
            .iter()
            .map(|(s, r)| ServiceRow {
                service: r.clone(),
                summary: where_it_runs(s, roster),
                health: health_of_service(s),
                status: state_of(s),
            })
            .collect(),
    }
}

#[must_use]
pub(crate) fn view(
    s: &ServiceInstanceView,
    roster: &[Member],
    ctx: &ToolCtx,
) -> Option<ServiceView> {
    let r = subject(RefKind::Service, &s.id, &s.name)?;
    let key = ItemKey::entity(r.id);
    let placement = ServiceSection {
        key: key.under("placement"),
        seam: SeamKind::Placement,
        title: "Placement".to_owned(),
        health: health_of_service(s),
        facts: vec![
            fact("where", "Runs as", where_it_runs(s, roster)),
            fact("state", "State", txt(&state_of(s).label)),
        ],
        link: None,
    };
    let routes = ServiceSection {
        key: key.under("routes"),
        seam: SeamKind::Routes,
        title: "Routes".to_owned(),
        health: HealthLevel::Ok,
        facts: vec![fact(
            "routes",
            "Routes",
            txt(&count(s.routes.len(), "route", "routes")),
        )],
        link: Some(target(DestinationKind::Entity, Some(r.id))),
    };
    Some(ServiceView {
        subtitle: where_it_runs(s, roster),
        health: health_of_service(s),
        headline: txt(&state_of(s).label),
        attention: turned_off(s, &r, ctx).into_iter().collect(),
        sections: vec![placement, routes],
        service: r,
    })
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
    id = "019b57d4-fca8-7813-9a2e-d198592082ce",
    domain = "service",
    verb = "overview",
    role = "admin",
    execute_gated = false,
    data_mutation = false,
    tool_calls = ["service.instance.list", "system.list"],
    description = "Every service instance orca manages and where it runs, counted by runtime and system, with any turned-off service as attention."
)]
async fn service_overview_verb(_args: NoArgs, ctx: &ToolCtx) -> anyhow::Result<ServiceList> {
    let (instances, roster) = inputs(ctx).await?;
    Ok(list(&instances, &roster, ctx))
}

#[orca_tool(
    id = "019b581e-8688-7a32-a75d-e7eb51158373",
    domain = "service",
    verb = "view",
    role = "admin",
    execute_gated = false,
    data_mutation = false,
    tool_calls = ["service.instance.list", "system.list"],
    description = "One service: where it runs, its state, and how many routes it has, by seam. Its addresses are on its routes page."
)]
async fn service_view_verb(args: ServiceIdArgs, ctx: &ToolCtx) -> anyhow::Result<ServiceView> {
    let (instances, roster) = inputs(ctx).await?;
    instances
        .iter()
        .find(|s| crate::source::v7(&s.id) == Some(args.service_id))
        .and_then(|s| view(s, &roster, ctx))
        .ok_or_else(|| contract::OrcaError::not_found("This service is not in this fleet").into())
}

#[cfg(test)]
mod tests {
    use system_services::service_instance::ServiceInstanceView;

    const SAMPLE: &str = r#"[{"id":"0193a6f0-0000-7000-8000-0000000000c1","name":"adguard/node","host":"node","runtime":"lxc","method":"lxc","routes":[{"kind":"lan_v4","value":"192.0.2.5","port":80,"enabled":true}],"enabled":false,"endpoints":[]}]"#;

    #[test]
    fn a_turned_off_service_warns_with_one_voice_and_offers_to_turn_it_on() {
        let ctx = tool_registry::test_ctx();
        let instances: Vec<ServiceInstanceView> = serde_json::from_str(SAMPLE).unwrap();
        let list = super::list(&instances, &[], &ctx);
        assert_eq!(list.services.len(), 1);
        assert_eq!(list.health, crate::model::HealthLevel::Warn);
        assert_eq!(list.services[0].health, list.health);
        let view = super::view(&instances[0], &[], &ctx).unwrap();
        assert_eq!(view.health, view.attention[0].remedy.health);
        assert_eq!(view.sections.len(), 2);
    }
}
