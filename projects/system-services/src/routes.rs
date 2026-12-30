use std::cmp::Ordering;

use anyhow::Result;
use contract::ToolCtx;
use contract::api::{Finding, Health, HealthState, IsEmpty, Mutation, SortDir, parse_json};
use contract::paging::Page;
use contract::plan::{ExecutionPlan, PlannedChange};
use contract::remediation::ManualSteps;
use contract::resource::{Query, Resource, ResourceDecl};
use route::{RealizeOutcome, RealizeTarget, RouteCapabilities, RouteError};
use utils::BoxFuture;
use utils::route::{Route, RouteKind, Routes};

use crate::service_instance::endpoint_db;

const NAMES: [RouteKind; 3] = [
    RouteKind::Fqdn,
    RouteKind::TailscaleFqdn,
    RouteKind::PublicFqdn,
];
const UPSTREAM: RouteKind = RouteKind::LanV4;
const PUBLISHED_SCHEME: &str = "https";

#[derive::orca_struct(
    eq,
    description = "How the proxy reaches the workload: the scheme and port of its LAN address."
)]
pub struct RouteProxy {
    pub scheme: String,
    pub port: u16,
}

#[derive::orca_struct(
    description = "The names a workload is published under and the LAN address they point at. Writing one publishes its DNS records, proxy entries and port forwards through every registered realizer."
)]
pub struct WorkloadRoute {
    #[orca(description = "The id of the workload this route publishes.")]
    pub id: String,
    #[orca(description = "The workload this route publishes; the same as `id`.")]
    pub target: String,
    #[orca(
        optional,
        description = "The internal DNS name, e.g. `plex.home.example`."
    )]
    pub fqdn: Option<String>,
    #[orca(
        optional,
        description = "The LAN host or IP the names resolve to and the proxy forwards to."
    )]
    pub lan: Option<String>,
    #[orca(optional, description = "The name on the tailnet.")]
    pub tailnet: Option<String>,
    #[orca(
        optional,
        description = "The public DNS name; set means it is reachable from the internet."
    )]
    pub public: Option<String>,
    #[orca(optional)]
    pub proxy: Option<RouteProxy>,
    pub health: Health,
}

#[derive::orca_struct(args, default, description = "Which routes a list returns.")]
pub struct RouteFilter {
    #[arg(long)]
    #[orca(optional, description = "The id of the workload the route publishes.")]
    pub target: Option<String>,
    #[arg(long)]
    #[orca(
        optional,
        description = "Routes whose internal DNS name is this name or ends with it."
    )]
    pub fqdn: Option<String>,
    #[arg(long)]
    #[orca(
        optional,
        description = "Only routes with (`true`) or without (`false`) a public name."
    )]
    pub public: Option<bool>,
    #[arg(long)]
    #[orca(optional)]
    pub health: Option<HealthState>,
}

impl IsEmpty for RouteFilter {
    fn is_empty(&self) -> bool {
        self.target.is_none()
            && self.fqdn.is_none()
            && self.public.is_none()
            && self.health.is_none()
    }
}

#[derive::orca_struct(args, copy, eq, description = "What a route list is ordered by.")]
pub enum RouteSortKey {
    Target,
    Fqdn,
}

#[derive::orca_struct(
    args,
    description = "Address a route by the id of the workload it publishes."
)]
pub struct RouteKey {
    #[arg(long)]
    pub id: String,
}

#[derive::orca_struct(
    args,
    description = "A new route: the workload it publishes, its names and its LAN address."
)]
pub struct RouteDraft {
    #[arg(long)]
    #[orca(description = "The id of the workload to publish.")]
    pub target: String,
    #[arg(long)]
    #[orca(optional)]
    pub fqdn: Option<String>,
    #[arg(long)]
    #[orca(optional)]
    pub lan: Option<String>,
    #[arg(long)]
    #[orca(optional)]
    pub tailnet: Option<String>,
    #[arg(long)]
    #[orca(optional)]
    pub public: Option<String>,
    #[arg(long, value_parser = parse_json::<RouteProxy>)]
    #[orca(
        optional,
        description = "The proxy upstream as JSON, e.g. `{\"scheme\":\"http\",\"port\":32400}`."
    )]
    pub proxy: Option<RouteProxy>,
}

#[derive::orca_struct(
    args,
    default,
    description = "The route fields to set; an omitted field is left as it is and an empty name removes it."
)]
pub struct RouteChanges {
    #[arg(long)]
    #[orca(optional)]
    pub fqdn: Option<String>,
    #[arg(long)]
    #[orca(optional)]
    pub lan: Option<String>,
    #[arg(long)]
    #[orca(optional)]
    pub tailnet: Option<String>,
    #[arg(long)]
    #[orca(optional)]
    pub public: Option<String>,
    #[arg(long, value_parser = parse_json::<RouteProxy>)]
    #[orca(
        optional,
        description = "The proxy upstream as JSON, e.g. `{\"scheme\":\"http\",\"port\":32400}`."
    )]
    pub proxy: Option<RouteProxy>,
}

tool_registry::orca_resource!(collection WorkloadRoute = "route", [list, get, create, patch, delete]);

impl Resource for WorkloadRoute {
    type Item = Self;
    type Filter = RouteFilter;
    type SortKey = RouteSortKey;
    type Key = RouteKey;
    type Draft = RouteDraft;
    type Changes = RouteChanges;

    fn list(query: Query<Self>, _ctx: &ToolCtx) -> BoxFuture<'_, Result<Page<Self>>> {
        Box::pin(async move {
            let mut routes: Vec<Self> = published(&route::capabilities())?
                .into_iter()
                .filter(|r| r.matches(&query.filter))
                .collect();
            if let Some(sort) = &query.sort {
                routes.sort_by(|a, b| sort.dir.apply(a.order(b, sort.key)));
            }
            let search = contract::paging::ListQuery {
                search: query.q.clone(),
                page: query.page_params(),
            };
            Ok(search.apply(routes, |r| {
                [
                    r.target.as_str(),
                    r.fqdn.as_deref().unwrap_or_default(),
                    r.lan.as_deref().unwrap_or_default(),
                    r.tailnet.as_deref().unwrap_or_default(),
                    r.public.as_deref().unwrap_or_default(),
                ]
            }))
        })
    }

    fn get(key: RouteKey, _ctx: &ToolCtx) -> BoxFuture<'_, Result<Self>> {
        Box::pin(async move {
            let route = read(&key.id, &stored(&key.id)?, &route::capabilities());
            route
                .publishes()
                .then_some(route)
                .ok_or_else(|| missing(&key.id))
        })
    }

    fn create(draft: RouteDraft, ctx: &ToolCtx) -> BoxFuture<'_, Result<Mutation<Self>>> {
        Box::pin(async move {
            let id = draft.target.clone();
            write(&id, Self::TOOLS.create.name, json(&draft), ctx, |current| {
                if current.publishes() {
                    return Err(contract::OrcaError::conflict(format!(
                        "workload `{}` already has a route; patch it instead",
                        current.id
                    ))
                    .into());
                }
                Ok(current.with_draft(draft))
            })
            .await
        })
    }

    fn patch(
        key: RouteKey,
        changes: RouteChanges,
        ctx: &ToolCtx,
    ) -> BoxFuture<'_, Result<Mutation<Self>>> {
        Box::pin(async move {
            write(
                &key.id,
                Self::TOOLS.patch.name,
                json(&changes),
                ctx,
                |current| {
                    if !current.publishes() {
                        return Err(missing(&current.id));
                    }
                    Ok(current.with_changes(changes))
                },
            )
            .await
        })
    }

    fn delete(key: RouteKey, ctx: &ToolCtx) -> BoxFuture<'_, Result<Mutation<Self>>> {
        Box::pin(async move {
            let mut deleted = None;
            let mutation = write(
                &key.id,
                Self::TOOLS.delete.name,
                json(&key),
                ctx,
                |current| {
                    if !current.publishes() {
                        return Err(missing(&current.id));
                    }
                    deleted = Some(current.clone());
                    Ok(current.unpublished())
                },
            )
            .await?;
            Ok(match (mutation, deleted) {
                (Mutation::Applied { .. }, Some(route)) => Mutation::Applied { value: route },
                (other, _) => other,
            })
        })
    }

    fn select(filter: RouteFilter, _ctx: &ToolCtx) -> BoxFuture<'_, Result<Vec<String>>> {
        Box::pin(async move {
            Ok(published(&route::capabilities())?
                .into_iter()
                .filter(|r| r.matches(&filter))
                .map(|r| r.id)
                .collect())
        })
    }
}

async fn write(
    id: &str,
    tool: &'static str,
    args: serde_json::Value,
    ctx: &ToolCtx,
    change: impl FnOnce(WorkloadRoute) -> Result<WorkloadRoute>,
) -> Result<Mutation<WorkloadRoute>> {
    let mut row = endpoint_db::get_by_id(id)?.ok_or_else(|| missing(id))?;
    let realizers = route::capabilities();
    let current = read(id, &row.routes, &realizers);
    let next = change(current.clone())?;
    next.validate()?;
    let delta = Delta::between(&current, &next);
    if ctx.dry_run() {
        let plan = ExecutionPlan::generic(tool, args.into()).detailed(
            format!("route `{id}` would change as listed"),
            delta.plan(&next, &realizers),
        );
        return Ok(Mutation::Plan {
            plan: Box::new(plan),
        });
    }
    row.routes = rewritten(&current, row.routes, &next);
    endpoint_db::update(&row)?;
    let outcomes = delta.realize(&next).await;
    Ok(Mutation::Applied {
        value: read(id, &row.routes, &realizers).with_failures(&outcomes),
    })
}

fn published(realizers: &RouteCapabilities) -> Result<Vec<WorkloadRoute>> {
    Ok(endpoint_db::list_with_ids()?
        .into_iter()
        .map(|(id, row)| read(&id, &row.routes, realizers))
        .filter(WorkloadRoute::publishes)
        .collect())
}

fn stored(id: &str) -> Result<Routes> {
    Ok(endpoint_db::get_by_id(id)?
        .ok_or_else(|| missing(id))?
        .routes)
}

fn read(id: &str, routes: &Routes, realizers: &RouteCapabilities) -> WorkloadRoute {
    let name = |kind: RouteKind| routes.find_kind(kind.as_str()).map(|r| r.value.clone());
    let upstream = routes.find_kind(UPSTREAM.as_str());
    WorkloadRoute {
        id: id.to_owned(),
        target: id.to_owned(),
        fqdn: name(RouteKind::Fqdn),
        lan: upstream.map(|r| r.value.clone()),
        tailnet: name(RouteKind::TailscaleFqdn),
        public: name(RouteKind::PublicFqdn),
        proxy: upstream.and_then(|r| {
            Some(RouteProxy {
                scheme: r.scheme.clone()?,
                port: r.port?,
            })
        }),
        health: Health::default(),
    }
    .checked(realizers)
}

fn rewritten(current: &WorkloadRoute, routes: Routes, next: &WorkloadRoute) -> Routes {
    let moved = current.upstream_moved(next);
    let upstream = next
        .lan
        .as_deref()
        .filter(|_| moved)
        .map(|host| upstream_route(host, next.proxy.as_ref()));
    let kept = routes.into_vec().into_iter().filter(|r| {
        !NAMES.iter().any(|k| r.kind == k.as_str()) && !(moved && r.kind == UPSTREAM.as_str())
    });
    next.names()
        .map(|(kind, value)| name_route(kind, value))
        .chain(upstream)
        .chain(kept)
        .collect()
}

fn name_route(kind: RouteKind, value: &str) -> Route {
    Route {
        register: true,
        ..Route::new(kind.as_str(), PUBLISHED_SCHEME, value, None)
    }
}

fn upstream_route(host: &str, proxy: Option<&RouteProxy>) -> Route {
    proxy.map_or_else(
        || Route::mesh(UPSTREAM.as_str(), host, None),
        |p| Route::new(UPSTREAM.as_str(), p.scheme.as_str(), host, Some(p.port)),
    )
}

struct Delta {
    withdraw: Vec<(RouteKind, String)>,
    register: Vec<(RouteKind, String)>,
    upstream: Option<(Option<String>, Option<String>)>,
}

impl Delta {
    fn between(current: &WorkloadRoute, next: &WorkloadRoute) -> Self {
        let moved = current.upstream_moved(next);
        let kept: Vec<(RouteKind, &str)> = next.names().collect();
        let had: Vec<(RouteKind, &str)> = current.names().collect();
        Self {
            withdraw: had
                .iter()
                .filter(|n| !kept.contains(n))
                .map(|(k, v)| (*k, (*v).to_owned()))
                .collect(),
            register: kept
                .iter()
                .filter(|n| moved || !had.contains(n))
                .map(|(k, v)| (*k, (*v).to_owned()))
                .collect(),
            upstream: moved.then(|| (current.lan.clone(), next.lan.clone())),
        }
    }

    fn plan(&self, next: &WorkloadRoute, realizers: &RouteCapabilities) -> Vec<PlannedChange> {
        let via = |kind: RouteKind| {
            realizers.kinds.get(kind.as_str()).map_or_else(
                || "no realizer is registered".to_owned(),
                |providers| format!("via {}", providers.join(", ")),
            )
        };
        let upstream = self.upstream.iter().map(|(old, new)| {
            PlannedChange::new(format!("route.{}.lan", next.id), "set").with_detail(format!(
                "{} -> {}",
                old.as_deref().unwrap_or("none"),
                new.as_deref().unwrap_or("none")
            ))
        });
        let withdrawn = self.withdraw.iter().map(|(kind, value)| {
            PlannedChange::new(format!("route.{}.{}", next.id, kind.as_str()), "withdraw")
                .with_detail(format!("{value} {}", via(*kind)))
        });
        let registered = self.register.iter().map(|(kind, value)| {
            PlannedChange::new(format!("route.{}.{}", next.id, kind.as_str()), "register")
                .with_detail(format!("{value} {}", via(*kind)))
        });
        upstream.chain(withdrawn).chain(registered).collect()
    }

    async fn realize(&self, next: &WorkloadRoute) -> Vec<RealizeOutcome> {
        let target = next.realize_target();
        let mut outcomes = Vec::new();
        for (kind, value) in &self.withdraw {
            outcomes.extend(reported(route::withdraw(&name_route(*kind, value)).await));
        }
        for (kind, value) in &self.register {
            outcomes.extend(reported(
                route::register(&name_route(*kind, value), &target).await,
            ));
        }
        outcomes
    }
}

fn reported(result: Result<Vec<RealizeOutcome>, RouteError>) -> Vec<RealizeOutcome> {
    match result {
        Ok(outcomes) => outcomes,
        Err(RouteError::Unavailable(_)) => Vec::new(),
        Err(e) => vec![RealizeOutcome {
            provider: "route".to_owned(),
            ok: false,
            detail: e.to_string(),
        }],
    }
}

impl WorkloadRoute {
    fn names(&self) -> impl Iterator<Item = (RouteKind, &str)> {
        [&self.fqdn, &self.tailnet, &self.public]
            .into_iter()
            .zip(NAMES)
            .filter_map(|(value, kind)| value.as_deref().map(|v| (kind, v)))
    }

    fn publishes(&self) -> bool {
        self.names().next().is_some()
    }

    fn upstream_moved(&self, next: &Self) -> bool {
        self.lan != next.lan || self.proxy != next.proxy
    }

    fn realize_target(&self) -> RealizeTarget {
        RealizeTarget {
            host: self.lan.clone().unwrap_or_default(),
            port: self.proxy.as_ref().map(|p| p.port),
            scheme: self.proxy.as_ref().map(|p| p.scheme.clone()),
        }
    }

    fn with_draft(self, draft: RouteDraft) -> Self {
        Self {
            fqdn: draft.fqdn,
            lan: draft.lan.or(self.lan),
            tailnet: draft.tailnet,
            public: draft.public,
            proxy: draft.proxy.or(self.proxy),
            ..self
        }
    }

    fn with_changes(self, changes: RouteChanges) -> Self {
        Self {
            fqdn: set(self.fqdn, changes.fqdn),
            lan: set(self.lan, changes.lan),
            tailnet: set(self.tailnet, changes.tailnet),
            public: set(self.public, changes.public),
            proxy: changes.proxy.or(self.proxy),
            ..self
        }
    }

    fn unpublished(self) -> Self {
        Self {
            fqdn: None,
            tailnet: None,
            public: None,
            ..self
        }
    }

    fn validate(&self) -> Result<()> {
        let names = [
            ("fqdn", &self.fqdn),
            ("tailnet", &self.tailnet),
            ("public", &self.public),
        ];
        if let Some((field, value)) = names.into_iter().find_map(|(field, value)| {
            value
                .as_deref()
                .filter(|v| !is_dns_name(v))
                .map(|v| (field, v))
        }) {
            return Err(invalid_field(field, format!("`{value}` is not a DNS name")));
        }
        if let Some(lan) = self
            .lan
            .as_deref()
            .filter(|h| !is_dns_name(h) && h.parse::<std::net::IpAddr>().is_err())
        {
            return Err(invalid_field(
                "lan",
                format!("`{lan}` is not a host name or IP"),
            ));
        }
        if self
            .proxy
            .as_ref()
            .is_some_and(|p| p.port == 0 || p.scheme.trim().is_empty())
        {
            return Err(invalid_field("proxy", "give a scheme and a non-zero port"));
        }
        Ok(())
    }

    fn checked(self, realizers: &RouteCapabilities) -> Self {
        let unrealized = self
            .names()
            .filter(|(kind, _)| !realizers.supports(kind.as_str()))
            .map(|(kind, value)| Finding {
                id: format!("route.unrealized.{}", kind.as_str()),
                cause: format!(
                    "No plugin realizes {} routes, so `{value}` is not published.",
                    kind.label()
                ),
                remediation: vec![
                    ManualSteps::new("No installed plugin publishes this kind of name")
                        .step(
                            "Install a realizer",
                            "Install a plugin that publishes this kind of name, such as a DNS or proxy plugin.",
                        )
                        .into(),
                ],
                dismissed: false,
            });
        let no_upstream = (self.publishes() && self.lan.is_none()).then(|| Finding {
            id: "route.no_upstream".to_owned(),
            cause: "The route has names but no LAN address to point them at.".to_owned(),
            remediation: vec![
                ManualSteps::new("orca does not know where this workload listens")
                    .step(
                        "Set the LAN address",
                        format!("orca route patch --id {} --lan HOST", self.id),
                    )
                    .into(),
            ],
            dismissed: false,
        });
        let findings: Vec<Finding> = unrealized.chain(no_upstream).collect();
        self.with_findings(findings)
    }

    fn with_failures(self, outcomes: &[RealizeOutcome]) -> Self {
        let failed = outcomes.iter().filter(|o| !o.ok).map(|o| Finding {
            id: format!("route.realize.{}", o.provider),
            cause: format!("`{}` could not apply the route: {}", o.provider, o.detail),
            remediation: vec![
                ManualSteps::new("The realizer refused the change")
                    .step(
                        "Retry the route",
                        format!("orca route patch --id {} --dry-run", self.id),
                    )
                    .into(),
            ],
            dismissed: false,
        });
        let findings: Vec<Finding> = self
            .health
            .findings
            .clone()
            .into_iter()
            .chain(failed)
            .collect();
        self.with_findings(findings)
    }

    fn with_findings(self, findings: Vec<Finding>) -> Self {
        Self {
            health: Health {
                state: if findings.is_empty() {
                    HealthState::Ok
                } else {
                    HealthState::Degraded
                },
                findings,
            },
            ..self
        }
    }

    fn matches(&self, filter: &RouteFilter) -> bool {
        filter.target.as_ref().is_none_or(|t| t == &self.target)
            && filter.fqdn.as_deref().is_none_or(|f| {
                self.fqdn
                    .as_deref()
                    .is_some_and(|mine| mine == f || mine.ends_with(&format!(".{f}")))
            })
            && filter.public.is_none_or(|p| p == self.public.is_some())
            && filter.health.is_none_or(|h| h == self.health.state)
    }

    fn order(&self, other: &Self, key: RouteSortKey) -> Ordering {
        match key {
            RouteSortKey::Target => self.target.cmp(&other.target),
            RouteSortKey::Fqdn => self.fqdn.cmp(&other.fqdn),
        }
    }
}

trait Directed {
    fn apply(self, ordering: Ordering) -> Ordering;
}

impl Directed for SortDir {
    fn apply(self, ordering: Ordering) -> Ordering {
        match self {
            Self::Asc => ordering,
            Self::Desc => ordering.reverse(),
        }
    }
}

fn set(current: Option<String>, change: Option<String>) -> Option<String> {
    match change {
        Some(value) if value.trim().is_empty() => None,
        Some(value) => Some(value.trim().to_owned()),
        None => current,
    }
}

fn is_dns_name(name: &str) -> bool {
    name.len() <= 253
        && name.split('.').all(|label| {
            (1..=63).contains(&label.len())
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
        })
}

fn missing(id: &str) -> anyhow::Error {
    contract::OrcaError::not_found(format!("workload `{id}` has no route"))
        .with_code("route.not_found")
        .into()
}

fn invalid_field(field: &str, problem: impl Into<String>) -> anyhow::Error {
    contract::OrcaError::invalid(problem)
        .with_code("args.invalid")
        .with_field(field)
        .into()
}

fn json<T: serde::Serialize>(value: &T) -> serde_json::Value {
    serde_json::to_value(value).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use route::RouteRealizer;

    use super::*;
    use crate::service_instance::EndpointRow;

    #[derive(Default)]
    struct FakeRealizer {
        name: &'static str,
        kinds: Vec<&'static str>,
        calls: Mutex<Vec<String>>,
    }

    impl FakeRealizer {
        fn calls(&self) -> Vec<String> {
            self.calls.lock().map(|c| c.clone()).unwrap_or_default()
        }

        fn record(&self, call: String) {
            if let Ok(mut calls) = self.calls.lock() {
                calls.push(call);
            }
        }
    }

    impl RouteRealizer for FakeRealizer {
        fn provider(&self) -> &str {
            self.name
        }

        fn kinds(&self) -> Vec<String> {
            self.kinds.iter().map(ToString::to_string).collect()
        }

        fn realize<'a>(
            &'a self,
            route: &'a Route,
            target: &'a RealizeTarget,
        ) -> BoxFuture<'a, Result<(), RouteError>> {
            self.record(format!(
                "register {} -> {}:{:?}",
                route.value, target.host, target.port
            ));
            Box::pin(async { Ok(()) })
        }

        fn withdraw<'a>(&'a self, route: &'a Route) -> BoxFuture<'a, Result<(), RouteError>> {
            self.record(format!("withdraw {}", route.value));
            Box::pin(async { Ok(()) })
        }
    }

    fn fake(name: &'static str, kinds: &[&'static str]) -> Arc<FakeRealizer> {
        let realizer = Arc::new(FakeRealizer {
            name,
            kinds: kinds.to_vec(),
            ..FakeRealizer::default()
        });
        route::register_realizer(realizer.clone());
        realizer
    }

    fn ctx(dry_run: bool) -> ToolCtx {
        let config = contract::config::Config::under(std::path::Path::new("/tmp"));
        let mut ctx = ToolCtx::new(Arc::new(config));
        ctx.set_dry_run(dry_run);
        ctx
    }

    fn workload(name: &str, lan: &str) -> String {
        endpoint_db::insert(&EndpointRow {
            name: name.into(),
            host: "node-a".into(),
            runtime: String::new(),
            method: String::new(),
            routes: Routes::from(vec![Route::new("lan_v4", "http", lan, Some(32400))]),
            enabled: true,
        })
        .unwrap();
        endpoint_db::list_with_ids()
            .unwrap()
            .into_iter()
            .find(|(_, row)| row.name == name)
            .map(|(id, _)| id)
            .unwrap()
    }

    fn draft(target: &str, fqdn: &str) -> RouteDraft {
        RouteDraft {
            target: target.to_owned(),
            fqdn: Some(fqdn.to_owned()),
            lan: None,
            tailnet: None,
            public: None,
            proxy: None,
        }
    }

    fn query(filter: RouteFilter) -> Query<WorkloadRoute> {
        Query::<WorkloadRoute> {
            cursor: None,
            limit: None,
            q: None,
            filter,
            sort: None,
        }
    }

    fn applied(mutation: Mutation<WorkloadRoute>) -> WorkloadRoute {
        match mutation {
            Mutation::Applied { value } => value,
            other => panic!("expected applied, got {other:?}"),
        }
    }

    fn in_db(test: impl AsyncFnOnce()) {
        let dir = tempfile::tempdir().unwrap();
        db::with_thread_db_path(&dir.path().join("t.db"), || {
            tokio::runtime::Builder::new_current_thread()
                .build()
                .unwrap()
                .block_on(test());
        });
    }

    fn clear(names: &[&str]) {
        for name in names {
            route::deregister_realizer(name);
        }
    }

    #[test]
    #[serial_test::serial(route_realizers)]
    fn creating_a_route_stores_its_names_and_realizes_them_toward_the_lan_address() {
        in_db(async || {
            let dns = fake("dns", &["fqdn"]);
            let id = workload("plex/main", "10.0.0.5");
            let route = applied(
                WorkloadRoute::create(draft(&id, "plex.home.example"), &ctx(false))
                    .await
                    .unwrap(),
            );
            assert_eq!(route.fqdn.as_deref(), Some("plex.home.example"));
            assert_eq!(route.lan.as_deref(), Some("10.0.0.5"));
            assert_eq!(route.health.state, HealthState::Ok);
            assert_eq!(
                dns.calls(),
                vec!["register plex.home.example -> 10.0.0.5:Some(32400)"]
            );
            let stored = endpoint_db::get_by_id(&id).unwrap().unwrap().routes;
            assert!(stored.find_kind("fqdn").is_some_and(|r| r.register));
            assert!(
                stored
                    .find_kind("lan_v4")
                    .is_some_and(|r| r.port == Some(32400))
            );
            clear(&["dns"]);
        });
    }

    #[test]
    #[serial_test::serial(route_realizers)]
    fn a_dry_run_plans_the_registration_and_changes_nothing() {
        in_db(async || {
            let dns = fake("dns", &["fqdn"]);
            let id = workload("plex/main", "10.0.0.5");
            let mutation = WorkloadRoute::create(draft(&id, "plex.home.example"), &ctx(true))
                .await
                .unwrap();
            let Mutation::Plan { plan } = mutation else {
                panic!("expected a plan");
            };
            let planned = serde_json::to_string(&plan).unwrap();
            assert!(planned.contains("register"));
            assert!(planned.contains("via dns"));
            assert!(dns.calls().is_empty());
            assert!(
                WorkloadRoute::get(RouteKey { id }, &ctx(false))
                    .await
                    .is_err()
            );
            clear(&["dns"]);
        });
    }

    #[test]
    #[serial_test::serial(route_realizers)]
    fn renaming_withdraws_the_old_name_and_deleting_withdraws_the_rest() {
        in_db(async || {
            let dns = fake("dns", &["fqdn"]);
            let id = workload("plex/main", "10.0.0.5");
            WorkloadRoute::create(draft(&id, "old.home.example"), &ctx(false))
                .await
                .unwrap();
            let changes = RouteChanges {
                fqdn: Some("new.home.example".to_owned()),
                ..RouteChanges::default()
            };
            let renamed = applied(
                WorkloadRoute::patch(RouteKey { id: id.clone() }, changes, &ctx(false))
                    .await
                    .unwrap(),
            );
            assert_eq!(renamed.fqdn.as_deref(), Some("new.home.example"));
            let deleted = applied(
                WorkloadRoute::delete(RouteKey { id: id.clone() }, &ctx(false))
                    .await
                    .unwrap(),
            );
            assert_eq!(deleted.fqdn.as_deref(), Some("new.home.example"));
            assert_eq!(
                dns.calls(),
                vec![
                    "register old.home.example -> 10.0.0.5:Some(32400)",
                    "withdraw old.home.example",
                    "register new.home.example -> 10.0.0.5:Some(32400)",
                    "withdraw new.home.example",
                ]
            );
            let stored = endpoint_db::get_by_id(&id).unwrap().unwrap().routes;
            assert!(stored.find_kind("fqdn").is_none());
            assert!(stored.find_kind("lan_v4").is_some());
            clear(&["dns"]);
        });
    }

    #[test]
    #[serial_test::serial(route_realizers)]
    fn a_name_no_realizer_handles_is_degraded_with_a_remedy() {
        in_db(async || {
            let id = workload("plex/main", "10.0.0.5");
            let mut route_draft = draft(&id, "plex.home.example");
            route_draft.public = Some("plex.example.com".to_owned());
            let _ = fake("dns", &["fqdn"]);
            let route = applied(
                WorkloadRoute::create(route_draft, &ctx(false))
                    .await
                    .unwrap(),
            );
            assert_eq!(route.health.state, HealthState::Degraded);
            let ids: Vec<&str> = route
                .health
                .findings
                .iter()
                .map(|f| f.id.as_str())
                .collect();
            assert_eq!(ids, vec!["route.unrealized.public_fqdn"]);
            assert!(!route.health.findings[0].remediation.is_empty());
            clear(&["dns"]);
        });
    }

    #[test]
    #[serial_test::serial(route_realizers)]
    fn the_list_filters_by_public_and_fqdn_suffix() {
        in_db(async || {
            let _ = fake("dns", &["fqdn", "public_fqdn"]);
            let plex = workload("plex/main", "10.0.0.5");
            let jelly = workload("jellyfin/main", "10.0.0.6");
            workload("bare/main", "10.0.0.7");
            let mut public = draft(&plex, "plex.home.example");
            public.public = Some("plex.example.com".to_owned());
            WorkloadRoute::create(public, &ctx(false)).await.unwrap();
            WorkloadRoute::create(draft(&jelly, "jellyfin.lab.example"), &ctx(false))
                .await
                .unwrap();
            let all = WorkloadRoute::list(query(RouteFilter::default()), &ctx(false))
                .await
                .unwrap();
            assert_eq!(all.items.len(), 2);
            let only_public = RouteFilter {
                public: Some(true),
                ..RouteFilter::default()
            };
            let page = WorkloadRoute::list(query(only_public), &ctx(false))
                .await
                .unwrap();
            assert_eq!(
                page.items.iter().map(|r| r.id.as_str()).collect::<Vec<_>>(),
                vec![plex.as_str()]
            );
            let in_lab = RouteFilter {
                fqdn: Some("lab.example".to_owned()),
                ..RouteFilter::default()
            };
            let page = WorkloadRoute::list(query(in_lab), &ctx(false))
                .await
                .unwrap();
            assert_eq!(
                page.items.iter().map(|r| r.id.as_str()).collect::<Vec<_>>(),
                vec![jelly.as_str()]
            );
            clear(&["dns"]);
        });
    }

    #[test]
    #[serial_test::serial(route_realizers)]
    fn a_second_create_and_an_invalid_name_are_refused() {
        in_db(async || {
            let id = workload("plex/main", "10.0.0.5");
            WorkloadRoute::create(draft(&id, "plex.home.example"), &ctx(false))
                .await
                .unwrap();
            assert!(
                WorkloadRoute::create(draft(&id, "other.home.example"), &ctx(false))
                    .await
                    .is_err()
            );
            let bad = RouteChanges {
                fqdn: Some("https://plex".to_owned()),
                ..RouteChanges::default()
            };
            let error = WorkloadRoute::patch(RouteKey { id }, bad, &ctx(false))
                .await
                .unwrap_err();
            let field = error
                .downcast_ref::<contract::OrcaError>()
                .and_then(|e| e.field.clone());
            assert_eq!(field.as_deref(), Some("fqdn"));
        });
    }
}
