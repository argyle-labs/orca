use std::cmp::Ordering;

use anyhow::Result;
use contract::ToolCtx;
use contract::api::{Health, HealthState, IsEmpty, Mutation, parse_json};
use contract::network::{
    PeerKind, ProviderSeam, RULES, ResolvedTrafficRule, TrafficRule, TrafficRuleKind,
    TrafficRulePeer,
};
use contract::paging::Page;
use contract::provider_registry::ProviderRegistry;
use contract::resource::{Query, Resource};
use utils::BoxFuture;
use utils::id::Id;
use utils::route::RouteKind;

use crate::networks::{NetworkItem, is_name};
use crate::provided::{self, Provided, ProvidedCache, invalid_field, json};
use crate::service_instance::endpoint_db;

static CACHE: ProvidedCache<TrafficRule> = ProvidedCache::empty();

#[derive::orca_struct(
    description = "A firewall or NAT rule between named peers. Core resolves each name to addresses and every registered rule provider applies it where it decides."
)]
pub struct RuleItem {
    pub id: Id,
    #[orca(flatten)]
    pub rule: TrafficRule,
    pub health: Health,
}

#[derive::orca_struct(args, default, description = "Which rules a list returns.")]
pub struct RuleFilter {
    #[arg(long)]
    #[orca(optional)]
    pub name: Option<String>,
    #[arg(long)]
    #[orca(optional)]
    pub kind: Option<TrafficRuleKind>,
    #[arg(long)]
    #[orca(
        optional,
        description = "Rules with a peer of this name on either side."
    )]
    pub peer: Option<String>,
    #[arg(long)]
    #[orca(optional)]
    pub health: Option<HealthState>,
}

impl IsEmpty for RuleFilter {
    fn is_empty(&self) -> bool {
        self.name.is_none() && self.kind.is_none() && self.peer.is_none() && self.health.is_none()
    }
}

#[derive::orca_struct(args, copy, eq, description = "What a rule list is ordered by.")]
pub enum RuleSortKey {
    Name,
    Kind,
}

#[derive::orca_struct(args, no_default, description = "Address a rule by its id.")]
pub struct RuleKey {
    #[arg(long)]
    pub id: Id,
}

#[derive::orca_struct(
    args,
    description = "A new rule: its name, what it does, its peers and its ports."
)]
pub struct RuleDraft {
    #[arg(long)]
    #[orca(description = "The rule's name.")]
    pub name: String,
    #[command(flatten)]
    #[orca(flatten)]
    pub fields: RuleChanges,
}

#[derive::orca_struct(
    args,
    default,
    description = "The rule fields to set; an omitted field is left as it is."
)]
pub struct RuleChanges {
    #[arg(long)]
    #[orca(optional)]
    pub kind: Option<TrafficRuleKind>,
    #[arg(long, value_parser = parse_json::<TrafficRulePeer>)]
    #[orca(
        optional,
        description = "The source as JSON, e.g. `{\"kind\":\"network\",\"name\":\"iot\"}`."
    )]
    pub from: Option<TrafficRulePeer>,
    #[arg(long, value_parser = parse_json::<TrafficRulePeer>)]
    #[orca(
        optional,
        description = "The destination as JSON, e.g. `{\"kind\":\"internet\"}`."
    )]
    pub to: Option<TrafficRulePeer>,
    #[arg(long, value_delimiter = ',')]
    #[orca(
        optional,
        description = "The destination ports, comma-separated; an empty list means every port."
    )]
    pub ports: Option<Vec<u16>>,
}

tool_registry::orca_resource!(collection RuleItem = "rule", [list, get, create, patch, delete]);

impl Resource for RuleItem {
    type Item = Self;
    type Filter = RuleFilter;
    type SortKey = RuleSortKey;
    type Key = RuleKey;
    type Draft = RuleDraft;
    type Changes = RuleChanges;

    fn list(query: Query<Self>, _ctx: &ToolCtx) -> BoxFuture<'_, Result<Page<Self>>> {
        Box::pin(async move {
            provided::page(
                &query,
                |r: &Self| r.matches(&query.filter),
                Self::order,
                |r| {
                    [
                        r.rule.name.as_str(),
                        r.rule.from.name.as_deref().unwrap_or_default(),
                        r.rule.to.name.as_deref().unwrap_or_default(),
                    ]
                },
            )
        })
    }

    fn get(key: RuleKey, _ctx: &ToolCtx) -> BoxFuture<'_, Result<Self>> {
        Box::pin(async move { provided::item::<Self>(&key.id) })
    }

    fn create(draft: RuleDraft, ctx: &ToolCtx) -> BoxFuture<'_, Result<Mutation<Self>>> {
        Box::pin(async move {
            let args = json(&draft);
            let rule = pinned(draft.fields.applied(TrafficRule {
                name: draft.name.trim().to_owned(),
                ..TrafficRule::default()
            }))?;
            provided::create::<Self>(rule, args, ctx).await
        })
    }

    fn patch(
        key: RuleKey,
        changes: RuleChanges,
        ctx: &ToolCtx,
    ) -> BoxFuture<'_, Result<Mutation<Self>>> {
        Box::pin(async move {
            let args = json(&changes);
            let pins = RulePins {
                from: changes.from.clone().map(pinned_peer).transpose()?,
                to: changes.to.clone().map(pinned_peer).transpose()?,
            };
            provided::patch::<Self>(&key.id, args, ctx, |rule| pins.over(changes.applied(rule)))
                .await
        })
    }

    fn delete(key: RuleKey, ctx: &ToolCtx) -> BoxFuture<'_, Result<Mutation<Self>>> {
        Box::pin(async move { provided::delete::<Self>(&key.id, json(&key), ctx).await })
    }

    fn select(filter: RuleFilter, _ctx: &ToolCtx) -> BoxFuture<'_, Result<Vec<String>>> {
        Box::pin(async move {
            Ok(provided::items::<Self>()?
                .into_iter()
                .filter(|r| r.matches(&filter))
                .map(|r| r.id.into_string())
                .collect())
        })
    }
}

impl Provided for RuleItem {
    type Spec = TrafficRule;
    type Write = ResolvedTrafficRule;

    fn registry()
    -> &'static ProviderRegistry<dyn ProviderSeam<Item = TrafficRule, Write = ResolvedTrafficRule>>
    {
        &RULES
    }

    fn cache() -> &'static ProvidedCache<TrafficRule> {
        &CACHE
    }

    fn name(spec: &TrafficRule) -> &str {
        &spec.name
    }

    fn build(id: Id, rule: TrafficRule, health: Health) -> Self {
        Self { id, rule, health }
    }

    fn validate(spec: &TrafficRule) -> Result<()> {
        if !is_name(&spec.name) {
            return Err(invalid_field(
                "name",
                format!("`{}` is not a rule name", spec.name),
            ));
        }
        if spec.kind == TrafficRuleKind::Unknown {
            return Err(invalid_field(
                "kind",
                "give a kind: allow, deny, nat-in or nat-out",
            ));
        }
        validate_peer("from", &spec.from)?;
        validate_peer("to", &spec.to)?;
        if spec.ports.contains(&0) {
            return Err(invalid_field("ports", "ports run from 1 to 65535"));
        }
        Ok(())
    }

    fn resolve(spec: &TrafficRule) -> BoxFuture<'_, Result<ResolvedTrafficRule>> {
        Box::pin(async move {
            Ok(ResolvedTrafficRule {
                from_addresses: addresses("from", &spec.from)?,
                to_addresses: addresses("to", &spec.to)?,
                rule: renamed(spec.clone()),
            })
        })
    }
}

pub(crate) fn referencing(kind: PeerKind, id: &str, name: &str) -> Result<Vec<RuleItem>> {
    let targets = |peer: &TrafficRulePeer| {
        peer.kind == kind
            && peer.id.as_deref().map_or_else(
                || peer.name.as_deref().is_some_and(|n| n == id || n == name),
                |pinned| pinned == id,
            )
    };
    Ok(provided::items::<RuleItem>()?
        .into_iter()
        .filter(|item| targets(&item.rule.from) || targets(&item.rule.to))
        .collect())
}

pub(crate) async fn repoint(kind: PeerKind, id: &str, name: &str, ctx: &ToolCtx) {
    let rules = match referencing(kind, id, name) {
        Ok(rules) => rules,
        Err(error) => {
            tracing::warn!(%error, "the rules naming a changed peer could not be read");
            return;
        }
    };
    for item in rules {
        let key = json(&RuleKey {
            id: item.id.clone(),
        });
        if let Err(error) = provided::patch::<RuleItem>(&item.id, key, ctx, renamed).await {
            tracing::warn!(rule = %item.rule.name, %error, "a rule could not be re-resolved");
        }
    }
}

struct RulePins {
    from: Option<TrafficRulePeer>,
    to: Option<TrafficRulePeer>,
}

impl RulePins {
    fn over(self, rule: TrafficRule) -> TrafficRule {
        TrafficRule {
            from: self.from.unwrap_or(rule.from),
            to: self.to.unwrap_or(rule.to),
            ..rule
        }
    }
}

fn pinned(rule: TrafficRule) -> Result<TrafficRule> {
    Ok(TrafficRule {
        from: pinned_peer(rule.from)?,
        to: pinned_peer(rule.to)?,
        ..rule
    })
}

fn pinned_peer(peer: TrafficRulePeer) -> Result<TrafficRulePeer> {
    let target = match (peer.kind, &peer.id, peer.name.as_deref()) {
        (PeerKind::Network, Some(id), _) => network_by_id(id)?,
        (PeerKind::Network, None, Some(name)) => network_named(name)?,
        (PeerKind::Workload, Some(id), _) => endpoint_db::find_key(id)?,
        (PeerKind::Workload, None, Some(name)) => endpoint_db::find_key(name)?,
        _ => return Ok(peer),
    };
    let Some((id, name)) = target else {
        return Ok(peer);
    };
    Ok(TrafficRulePeer {
        id: Some(id.parse()?),
        name: Some(name),
        ..peer
    })
}

fn network_by_id(id: &Id) -> Result<Option<(String, String)>> {
    Ok(provided::items::<NetworkItem>()?
        .into_iter()
        .find(|n| n.id == *id)
        .map(|n| (n.id.into_string(), n.network.name)))
}

fn network_named(name: &str) -> Result<Option<(String, String)>> {
    Ok(provided::items::<NetworkItem>()?
        .into_iter()
        .find(|n| n.network.name == name)
        .map(|n| (n.id.into_string(), n.network.name)))
}

fn renamed(rule: TrafficRule) -> TrafficRule {
    TrafficRule {
        from: renamed_peer(rule.from),
        to: renamed_peer(rule.to),
        ..rule
    }
}

fn renamed_peer(peer: TrafficRulePeer) -> TrafficRulePeer {
    let current = match (peer.kind, &peer.id) {
        (PeerKind::Network, Some(id)) => network_by_id(id),
        (PeerKind::Workload, Some(id)) => endpoint_db::find_key(id),
        _ => return peer,
    };
    match current {
        Ok(Some((_, name))) => TrafficRulePeer {
            name: Some(name),
            ..peer
        },
        Ok(None) => peer,
        Err(error) => {
            tracing::warn!(%error, "a rule peer's current name could not be read");
            peer
        }
    }
}

fn validate_peer(field: &str, peer: &TrafficRulePeer) -> Result<()> {
    match (peer.kind, peer.name.as_deref()) {
        (PeerKind::Unknown, _) => Err(invalid_field(
            field,
            "give a peer kind: workload, network or internet",
        )),
        (PeerKind::Internet, Some(_)) => Err(invalid_field(field, "the internet takes no name")),
        (PeerKind::Internet, None) => Ok(()),
        (_, Some(name)) if !name.trim().is_empty() => Ok(()),
        (_, _) => Err(invalid_field(field, "name the workload or network")),
    }
}

fn addresses(field: &str, peer: &TrafficRulePeer) -> Result<Vec<String>> {
    let name = peer.name.as_deref().unwrap_or_default();
    let key = peer.id.as_deref().unwrap_or(name);
    let resolved = match peer.kind {
        PeerKind::Workload => workload_address(key)?,
        PeerKind::Network => provided::items::<NetworkItem>()?
            .into_iter()
            .find(|n| {
                peer.id
                    .as_ref()
                    .map_or_else(|| n.network.name == name, |id| n.id == *id)
            })
            .and_then(|n| n.network.subnet),
        PeerKind::Internet => return Ok(Vec::new()),
        PeerKind::Unknown => None,
    };
    resolved
        .map(|address| vec![address])
        .ok_or_else(|| invalid_field(field, format!("orca cannot resolve `{name}` to an address")))
}

fn workload_address(name: &str) -> Result<Option<String>> {
    let Some((id, _)) = endpoint_db::find_key(name)? else {
        return Ok(None);
    };
    Ok(endpoint_db::get_by_id(&id)?.and_then(|row| {
        row.routes
            .find_kind(RouteKind::LanV4.as_str())
            .map(|route| route.value.clone())
    }))
}

impl RuleItem {
    fn matches(&self, filter: &RuleFilter) -> bool {
        let named = |peer: &TrafficRulePeer, name: &str| peer.name.as_deref() == Some(name);
        filter.name.as_deref().is_none_or(|n| self.rule.name == n)
            && filter.kind.is_none_or(|k| k == self.rule.kind)
            && filter
                .peer
                .as_deref()
                .is_none_or(|p| named(&self.rule.from, p) || named(&self.rule.to, p))
            && filter.health.is_none_or(|h| h == self.health.state)
    }

    fn order(&self, other: &Self, key: RuleSortKey) -> Ordering {
        match key {
            RuleSortKey::Name => self.rule.name.cmp(&other.rule.name),
            RuleSortKey::Kind => {
                (self.rule.kind, &self.rule.name).cmp(&(other.rule.kind, &other.rule.name))
            }
        }
    }
}

impl RuleChanges {
    fn applied(self, rule: TrafficRule) -> TrafficRule {
        TrafficRule {
            kind: self.kind.unwrap_or(rule.kind),
            from: self.from.unwrap_or(rule.from),
            to: self.to.unwrap_or(rule.to),
            ports: self.ports.unwrap_or(rule.ports),
            ..rule
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use utils::route::{Route, Routes};

    use super::*;
    use crate::networks::tests::{key, registered};
    use crate::networks::{NetworkChanges, NetworkSettings};
    use crate::provided::refresh;
    use crate::provided::test_support::{ctx, in_db};
    use crate::routes::{RouteChanges, RouteDraft, RouteKey, WorkloadRoute};
    use crate::service_instance::EndpointRow;
    use contract::testing::{FakeNetworks, iot};

    #[derive(Default)]
    struct FakeRules {
        name: &'static str,
        written: Mutex<Vec<ResolvedTrafficRule>>,
    }

    impl ProviderSeam for FakeRules {
        type Item = TrafficRule;
        type Write = ResolvedTrafficRule;

        fn provider(&self) -> &str {
            self.name
        }

        fn list(&self) -> BoxFuture<'_, Result<Vec<TrafficRule>>> {
            Box::pin(async { Ok(Vec::new()) })
        }

        fn upsert<'a>(&'a self, write: &'a ResolvedTrafficRule) -> BoxFuture<'a, Result<()>> {
            if let Ok(mut written) = self.written.lock() {
                written.push(write.clone());
            }
            Box::pin(async { Ok(()) })
        }

        fn remove<'a>(&'a self, _name: &'a str) -> BoxFuture<'a, Result<()>> {
            Box::pin(async { Ok(()) })
        }
    }

    fn reset() {
        crate::networks::tests::reset();
        for seam in RULES.providers() {
            RULES.deregister(seam.provider());
        }
        CACHE.forget();
    }

    fn workload(name: &str, lan: &str) {
        endpoint_db::insert(&EndpointRow {
            name: name.into(),
            host: "node-a".into(),
            runtime: String::new(),
            method: String::new(),
            routes: Routes::from(vec![Route::new("lan_v4", "http", lan, Some(32400))]),
            enabled: true,
        })
        .unwrap();
    }

    fn peer(kind: PeerKind, name: Option<&str>) -> TrafficRulePeer {
        TrafficRulePeer {
            kind,
            name: name.map(ToOwned::to_owned),
            id: None,
        }
    }

    fn draft(name: &str, from: TrafficRulePeer, to: TrafficRulePeer) -> RuleDraft {
        RuleDraft {
            name: name.to_owned(),
            fields: RuleChanges {
                kind: Some(TrafficRuleKind::Allow),
                from: Some(from),
                to: Some(to),
                ports: Some(vec![32400]),
            },
        }
    }

    #[test]
    #[serial_test::serial(network_providers)]
    fn a_rule_written_by_name_reaches_providers_resolved_to_addresses() {
        in_db(async || {
            reset();
            let _registered = registered(FakeNetworks {
                name: "router",
                held: Mutex::new(vec![iot()]),
                ..FakeNetworks::default()
            });
            let firewall = Arc::new(FakeRules {
                name: "firewall",
                ..FakeRules::default()
            });
            refresh::<NetworkItem>().await;
            RULES
                .register("rule-tests", Arc::<FakeRules>::clone(&firewall))
                .unwrap();
            workload("plex/main", "10.0.0.5");
            let rule = RuleItem::create(
                draft(
                    "iot-to-plex",
                    peer(PeerKind::Network, Some("iot")),
                    peer(PeerKind::Workload, Some("plex/main")),
                ),
                &ctx(false),
            )
            .await
            .unwrap();
            let Mutation::Applied { value } = rule else {
                panic!("expected applied");
            };
            assert_eq!(value.health.state, HealthState::Ok);
            let written = firewall.written.lock().unwrap().clone();
            assert_eq!(written.len(), 1);
            assert_eq!(written[0].from_addresses, vec!["10.0.20.0/24".to_owned()]);
            assert_eq!(written[0].to_addresses, vec!["10.0.0.5".to_owned()]);
            assert_eq!(written[0].rule.ports, vec![32400]);
            reset();
        });
    }

    #[test]
    #[serial_test::serial(network_providers)]
    fn a_provider_change_invalidates_the_cache_without_a_daemon_key() {
        in_db(async || {
            reset();
            assert!(!system::periodic::daemon_ready());
            crate::provided::started::<RuleItem>();
            let before = CACHE.invalidations();
            RULES
                .register(
                    "rule-tests",
                    Arc::new(FakeRules {
                        name: "invalidator",
                        ..FakeRules::default()
                    }),
                )
                .unwrap();
            assert!(CACHE.invalidations() > before);
            reset();
        });
    }

    fn plex_rule_behind(firewall: &Arc<FakeRules>) -> RuleDraft {
        RULES
            .register("rule-tests", Arc::<FakeRules>::clone(firewall))
            .unwrap();
        workload("plex/main", "10.0.0.5");
        draft(
            "iot-to-plex",
            peer(PeerKind::Network, Some("iot")),
            peer(PeerKind::Workload, Some("plex/main")),
        )
    }

    async fn iot_rule_to_plex() -> Arc<FakeRules> {
        reset();
        let firewall = Arc::new(FakeRules {
            name: "firewall",
            ..FakeRules::default()
        });
        let _registered = registered(FakeNetworks {
            name: "router",
            held: Mutex::new(vec![iot()]),
            ..FakeNetworks::default()
        });
        refresh::<NetworkItem>().await;
        RuleItem::create(plex_rule_behind(&firewall), &ctx(false))
            .await
            .unwrap();
        firewall
    }

    fn pushed(firewall: &FakeRules) -> Vec<(Vec<String>, Vec<String>)> {
        firewall
            .written
            .lock()
            .unwrap()
            .iter()
            .map(|w| (w.from_addresses.clone(), w.to_addresses.clone()))
            .collect()
    }

    #[test]
    #[serial_test::serial(network_providers)]
    fn a_changed_subnet_repushes_its_rules_and_a_used_network_is_not_deleted() {
        in_db(async || {
            let firewall = iot_rule_to_plex().await;
            let changes = NetworkChanges {
                settings: NetworkSettings {
                    subnet: Some("10.0.21.0/24".into()),
                    ..NetworkSettings::default()
                },
                ..NetworkChanges::default()
            };
            let iot = key("iot").await;
            NetworkItem::patch(iot.clone(), changes, &ctx(false))
                .await
                .unwrap();
            let to = vec!["10.0.0.5".to_owned()];
            assert_eq!(
                pushed(&firewall),
                vec![
                    (vec!["10.0.20.0/24".to_owned()], to.clone()),
                    (vec!["10.0.21.0/24".to_owned()], to),
                ]
            );
            let error = NetworkItem::delete(iot.clone(), &ctx(false))
                .await
                .unwrap_err();
            let refused = error.downcast_ref::<contract::OrcaError>().unwrap();
            assert_eq!(refused.field.as_deref(), Some("id"));
            assert!(error.to_string().contains("network `iot`"));
            assert!(error.to_string().contains("iot-to-plex"));
            assert!(NetworkItem::get(iot, &ctx(false)).await.is_ok());
            reset();
        });
    }

    #[test]
    #[serial_test::serial(network_providers)]
    fn a_rule_peer_follows_its_network_across_a_rename() {
        in_db(async || {
            let firewall = iot_rule_to_plex().await;
            let iot = key("iot").await;
            let changes = NetworkChanges {
                name: Some("things".into()),
                ..NetworkChanges::default()
            };
            NetworkItem::patch(iot.clone(), changes, &ctx(false))
                .await
                .unwrap();
            let rule = RuleItem::list(by_name("iot-to-plex"), &ctx(false))
                .await
                .unwrap()
                .items
                .remove(0);
            assert_eq!(rule.rule.from.id.as_ref(), Some(&iot.id));
            assert_eq!(rule.rule.from.name.as_deref(), Some("things"));
            let written = firewall.written.lock().unwrap().clone();
            let last = written.last().unwrap();
            assert_eq!(last.rule.from.name.as_deref(), Some("things"));
            assert_eq!(last.from_addresses, vec!["10.0.20.0/24".to_owned()]);
            let got = RuleItem::get(
                RuleKey {
                    id: rule.id.clone(),
                },
                &ctx(false),
            )
            .await
            .unwrap();
            assert_eq!(got.rule.name, "iot-to-plex");
            let error = NetworkItem::delete(iot, &ctx(false)).await.unwrap_err();
            assert!(error.to_string().contains("network `things`"));
            assert!(error.to_string().contains("iot-to-plex"));
            reset();
        });
    }

    fn by_name(name: &str) -> Query<RuleItem> {
        Query::<RuleItem> {
            cursor: None,
            limit: None,
            q: None,
            filter: RuleFilter {
                name: Some(name.to_owned()),
                ..RuleFilter::default()
            },
            sort: None,
        }
    }

    #[test]
    #[serial_test::serial(network_providers, route_realizers)]
    fn a_moved_workload_lan_address_repushes_its_rules() {
        in_db(async || {
            let firewall = iot_rule_to_plex().await;
            let (id, _) = endpoint_db::find_key("plex/main").unwrap().unwrap();
            let id: Id = id.parse().unwrap();
            WorkloadRoute::create(
                RouteDraft {
                    target: id.clone(),
                    fields: RouteChanges {
                        fqdn: Some("plex.home.example".into()),
                        ..RouteChanges::default()
                    },
                },
                &ctx(false),
            )
            .await
            .unwrap();
            let changes = RouteChanges {
                lan: Some("10.0.0.9".into()),
                ..RouteChanges::default()
            };
            WorkloadRoute::patch(RouteKey { id }, changes, &ctx(false))
                .await
                .unwrap();
            let to: Vec<Vec<String>> = pushed(&firewall).into_iter().map(|(_, to)| to).collect();
            assert_eq!(
                to,
                vec![vec!["10.0.0.5".to_owned()], vec!["10.0.0.9".to_owned()]]
            );
            reset();
        });
    }

    #[test]
    #[serial_test::serial(network_providers)]
    fn the_internet_resolves_to_any_address_and_an_unknown_name_is_refused() {
        in_db(async || {
            reset();
            let firewall = Arc::new(FakeRules {
                name: "firewall",
                ..FakeRules::default()
            });
            RULES
                .register("rule-tests", Arc::<FakeRules>::clone(&firewall))
                .unwrap();
            workload("plex/main", "10.0.0.5");
            RuleItem::create(
                draft(
                    "plex-out",
                    peer(PeerKind::Workload, Some("plex/main")),
                    peer(PeerKind::Internet, None),
                ),
                &ctx(false),
            )
            .await
            .unwrap();
            assert!(firewall.written.lock().unwrap()[0].to_addresses.is_empty());
            let error = RuleItem::create(
                draft(
                    "ghost",
                    peer(PeerKind::Workload, Some("ghost/main")),
                    peer(PeerKind::Internet, None),
                ),
                &ctx(false),
            )
            .await
            .unwrap_err();
            let field = error
                .downcast_ref::<contract::OrcaError>()
                .and_then(|e| e.field.clone());
            assert_eq!(field.as_deref(), Some("from"));
            reset();
        });
    }

    #[test]
    #[serial_test::serial(network_providers)]
    fn with_no_rule_provider_a_rule_is_unrealized_and_filters_by_peer() {
        in_db(async || {
            reset();
            workload("plex/main", "10.0.0.5");
            let mutation = RuleItem::create(
                draft(
                    "plex-out",
                    peer(PeerKind::Workload, Some("plex/main")),
                    peer(PeerKind::Internet, None),
                ),
                &ctx(false),
            )
            .await
            .unwrap();
            let Mutation::Applied { value } = mutation else {
                panic!("expected applied");
            };
            assert_eq!(value.health.findings[0].id, "rule.unrealized");
            let query = |peer: &str| Query::<RuleItem> {
                cursor: None,
                limit: None,
                q: None,
                filter: RuleFilter {
                    peer: Some(peer.to_owned()),
                    ..RuleFilter::default()
                },
                sort: None,
            };
            let hit = RuleItem::list(query("plex/main"), &ctx(false))
                .await
                .unwrap();
            assert_eq!(hit.items.len(), 1);
            let miss = RuleItem::list(query("iot"), &ctx(false)).await.unwrap();
            assert!(miss.items.is_empty());
            reset();
        });
    }
}
