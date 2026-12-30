use std::cmp::Ordering;

use anyhow::Result;
use contract::ToolCtx;
use contract::api::{Health, HealthState, IsEmpty, Mutation, parse_json};
use contract::network::{NETWORKS, NetworkSegment, PeerKind, ProviderSeam, WifiBroadcast};
use contract::paging::Page;
use contract::provider_registry::ProviderRegistry;
use contract::resource::{Query, Resource};
use utils::BoxFuture;
use utils::id::Id;

use crate::provided::{self, Provided, ProvidedCache, json, set};
use crate::rules;

static CACHE: ProvidedCache<NetworkSegment> = ProvidedCache::empty();

#[derive::orca_struct(
    description = "A network: its VLAN, its subnet and its Wi-Fi. Writing one applies it through every registered network provider, and each provider decides where it lands."
)]
pub struct NetworkItem {
    pub id: Id,
    #[orca(flatten)]
    pub network: NetworkSegment,
    pub health: Health,
}

#[derive::orca_struct(args, default, description = "Which networks a list returns.")]
pub struct NetworkFilter {
    #[arg(long)]
    #[orca(optional)]
    pub name: Option<String>,
    #[arg(long)]
    #[orca(optional, description = "Networks tagged with this VLAN.")]
    pub vlan: Option<u16>,
    #[arg(long)]
    #[orca(optional, description = "Networks broadcasting this SSID.")]
    pub ssid: Option<String>,
    #[arg(long)]
    #[orca(optional)]
    pub health: Option<HealthState>,
}

impl IsEmpty for NetworkFilter {
    fn is_empty(&self) -> bool {
        self.name.is_none() && self.vlan.is_none() && self.ssid.is_none() && self.health.is_none()
    }
}

#[derive::orca_struct(args, copy, eq, description = "What a network list is ordered by.")]
pub enum NetworkSortKey {
    Name,
    Vlan,
}

#[derive::orca_struct(args, no_default, description = "Address a network by its id.")]
pub struct NetworkKey {
    #[arg(long)]
    pub id: Id,
}

#[derive::orca_struct(args, description = "A new network: its name, VLAN, subnet and Wi-Fi.")]
pub struct NetworkDraft {
    #[arg(long)]
    #[orca(description = "The network's name; rules address it by this name.")]
    pub name: String,
    #[command(flatten)]
    #[orca(flatten)]
    pub fields: NetworkSettings,
}

#[derive::orca_struct(
    args,
    default,
    description = "The network fields to set; an omitted field is left as it is."
)]
pub struct NetworkChanges {
    #[arg(long)]
    #[orca(
        optional,
        description = "A new name; rules that use the network follow it."
    )]
    pub name: Option<String>,
    #[command(flatten)]
    #[orca(flatten)]
    pub settings: NetworkSettings,
}

#[derive::orca_struct(args, default, description = "A network's VLAN, subnet and Wi-Fi.")]
pub struct NetworkSettings {
    #[arg(long)]
    #[orca(optional, description = "The VLAN tag, 1 to 4094; 0 removes the tag.")]
    pub vlan: Option<u16>,
    #[arg(long)]
    #[orca(
        optional,
        description = "The subnet in CIDR form; an empty value removes it."
    )]
    pub subnet: Option<String>,
    #[arg(long, value_parser = parse_json::<WifiBroadcast>)]
    #[orca(
        optional,
        description = "The Wi-Fi as JSON, e.g. `{\"ssid\":\"things\"}`; an empty SSID removes it."
    )]
    pub wifi: Option<WifiBroadcast>,
}

tool_registry::orca_resource!(collection NetworkItem = "network", [list, get, create, patch, delete]);

impl Resource for NetworkItem {
    type Item = Self;
    type Filter = NetworkFilter;
    type SortKey = NetworkSortKey;
    type Key = NetworkKey;
    type Draft = NetworkDraft;
    type Changes = NetworkChanges;

    fn list(query: Query<Self>, _ctx: &ToolCtx) -> BoxFuture<'_, Result<Page<Self>>> {
        Box::pin(async move {
            provided::page(
                &query,
                |n: &Self| n.matches(&query.filter),
                Self::order,
                |n| {
                    [
                        n.network.name.as_str(),
                        n.network.subnet.as_deref().unwrap_or_default(),
                        n.network.wifi.as_ref().map_or("", |w| w.ssid.as_str()),
                    ]
                },
            )
        })
    }

    fn get(key: NetworkKey, _ctx: &ToolCtx) -> BoxFuture<'_, Result<Self>> {
        Box::pin(async move { provided::item::<Self>(&key.id) })
    }

    fn create(draft: NetworkDraft, ctx: &ToolCtx) -> BoxFuture<'_, Result<Mutation<Self>>> {
        Box::pin(async move {
            let args = json(&draft);
            let network = draft.fields.applied(NetworkSegment {
                name: draft.name.trim().to_owned(),
                vlan: None,
                subnet: None,
                wifi: None,
            });
            provided::create::<Self>(network, args, ctx).await
        })
    }

    fn patch(
        key: NetworkKey,
        changes: NetworkChanges,
        ctx: &ToolCtx,
    ) -> BoxFuture<'_, Result<Mutation<Self>>> {
        Box::pin(async move {
            let args = json(&changes);
            let before = provided::item::<Self>(&key.id)?.network;
            let mutation =
                provided::patch::<Self>(&key.id, args, ctx, |network| changes.applied(network))
                    .await?;
            if let Mutation::Applied { value } = &mutation
                && (value.network.subnet != before.subnet || value.network.name != before.name)
            {
                rules::repoint(PeerKind::Network, &key.id, &before.name, ctx).await;
            }
            Ok(mutation)
        })
    }

    fn delete(key: NetworkKey, ctx: &ToolCtx) -> BoxFuture<'_, Result<Mutation<Self>>> {
        Box::pin(async move {
            let name = provided::name_of::<Self>(&key.id)?;
            let using = rules::referencing(PeerKind::Network, &key.id, &name)?;
            if !using.is_empty() {
                let names: Vec<&str> = using.iter().map(|r| r.rule.name.as_str()).collect();
                return Err(contract::OrcaError::invalid_field(
                    "id",
                    format!(
                        "network `{name}` is used by rule(s) {}; delete or change them first",
                        names.join(", ")
                    ),
                ));
            }
            provided::delete::<Self>(&key.id, json(&key), ctx).await
        })
    }

    fn select(filter: NetworkFilter, _ctx: &ToolCtx) -> BoxFuture<'_, Result<Vec<String>>> {
        Box::pin(async move {
            Ok(provided::items::<Self>()?
                .into_iter()
                .filter(|n| n.matches(&filter))
                .map(|n| n.id.into_string())
                .collect())
        })
    }
}

impl Provided for NetworkItem {
    type Spec = NetworkSegment;
    type Write = NetworkSegment;

    fn registry()
    -> &'static ProviderRegistry<dyn ProviderSeam<Item = NetworkSegment, Write = NetworkSegment>>
    {
        &NETWORKS
    }

    fn cache() -> &'static ProvidedCache<NetworkSegment> {
        &CACHE
    }

    fn name(spec: &NetworkSegment) -> &str {
        &spec.name
    }

    fn build(id: Id, network: NetworkSegment, health: Health) -> Self {
        Self {
            id,
            network,
            health,
        }
    }

    fn validate(spec: &NetworkSegment) -> Result<()> {
        if !is_name(&spec.name) {
            return Err(contract::OrcaError::invalid_field(
                "name",
                format!("`{}` is not a network name", spec.name),
            ));
        }
        if spec.vlan.is_some_and(|tag| !(1..=4094).contains(&tag)) {
            return Err(contract::OrcaError::invalid_field(
                "vlan",
                "give a VLAN tag from 1 to 4094",
            ));
        }
        if let Some(subnet) = spec.subnet.as_deref().filter(|s| !is_cidr(s)) {
            return Err(contract::OrcaError::invalid_field(
                "subnet",
                format!("`{subnet}` is not a subnet in CIDR form"),
            ));
        }
        if spec
            .wifi
            .as_ref()
            .is_some_and(|w| !(1..=32).contains(&w.ssid.trim().len()))
        {
            return Err(contract::OrcaError::invalid_field(
                "wifi",
                "give an SSID of 1 to 32 bytes",
            ));
        }
        Ok(())
    }

    fn resolve(spec: &NetworkSegment) -> BoxFuture<'_, Result<NetworkSegment>> {
        Box::pin(async move { Ok(spec.clone()) })
    }
}

impl NetworkItem {
    fn matches(&self, filter: &NetworkFilter) -> bool {
        filter
            .name
            .as_deref()
            .is_none_or(|n| self.network.name == n)
            && filter.vlan.is_none_or(|v| self.network.vlan == Some(v))
            && filter
                .ssid
                .as_deref()
                .is_none_or(|s| self.network.wifi.as_ref().is_some_and(|w| w.ssid == s))
            && filter.health.is_none_or(|h| h == self.health.state)
    }

    fn order(&self, other: &Self, key: NetworkSortKey) -> Ordering {
        match key {
            NetworkSortKey::Name => self.network.name.cmp(&other.network.name),
            NetworkSortKey::Vlan => self.network.vlan.cmp(&other.network.vlan),
        }
    }
}

impl NetworkChanges {
    fn applied(self, network: NetworkSegment) -> NetworkSegment {
        let network = NetworkSegment {
            name: self
                .name
                .map_or(network.name, |name| name.trim().to_owned()),
            ..network
        };
        self.settings.applied(network)
    }
}

impl NetworkSettings {
    fn applied(self, network: NetworkSegment) -> NetworkSegment {
        NetworkSegment {
            vlan: match self.vlan {
                Some(0) => None,
                Some(tag) => Some(tag),
                None => network.vlan,
            },
            subnet: set(network.subnet, self.subnet),
            wifi: match self.wifi {
                Some(wifi) if wifi.ssid.trim().is_empty() => None,
                Some(wifi) => Some(WifiBroadcast {
                    ssid: wifi.ssid.trim().to_owned(),
                }),
                None => network.wifi,
            },
            ..network
        }
    }
}

pub(crate) fn is_name(name: &str) -> bool {
    (1..=63).contains(&name.len())
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

fn is_cidr(subnet: &str) -> bool {
    subnet.split_once('/').is_some_and(|(addr, prefix)| {
        let width = match addr.parse::<std::net::IpAddr>() {
            Ok(std::net::IpAddr::V4(_)) => 32,
            Ok(std::net::IpAddr::V6(_)) => 128,
            Err(_) => return false,
        };
        prefix.parse::<u8>().is_ok_and(|p| p <= width)
    })
}

#[cfg(test)]
pub(crate) mod tests {
    use std::sync::{Arc, Mutex};

    use contract::testing::{FakeNetworks, iot};

    use super::*;
    use crate::provided::refresh;
    use crate::provided::test_support::{ctx, in_db};

    pub(crate) fn registered(fake: FakeNetworks) -> Arc<FakeNetworks> {
        let fake = Arc::new(fake);
        NETWORKS
            .register("network-tests", Arc::<FakeNetworks>::clone(&fake))
            .unwrap();
        fake
    }

    pub(crate) fn reset() {
        for seam in NETWORKS.providers() {
            NETWORKS.deregister(seam.provider());
        }
        CACHE.forget();
    }

    struct Stubborn {
        name: &'static str,
        held: Vec<NetworkSegment>,
        unlistable: bool,
    }

    impl ProviderSeam for Stubborn {
        type Item = NetworkSegment;
        type Write = NetworkSegment;

        fn provider(&self) -> &str {
            self.name
        }

        fn list(&self) -> BoxFuture<'_, Result<Vec<NetworkSegment>>> {
            let held = self.held.clone();
            let unlistable = self.unlistable;
            Box::pin(async move {
                if unlistable {
                    anyhow::bail!("stubborn is unreachable")
                }
                Ok(held)
            })
        }

        fn upsert<'a>(&'a self, _write: &'a NetworkSegment) -> BoxFuture<'a, Result<()>> {
            Box::pin(async { Err::<(), _>(anyhow::anyhow!("stubborn refuses")) })
        }

        fn remove<'a>(&'a self, _name: &'a str) -> BoxFuture<'a, Result<()>> {
            Box::pin(async { Err::<(), _>(anyhow::anyhow!("stubborn refuses")) })
        }
    }

    fn stubborn(held: Vec<NetworkSegment>, unlistable: bool) {
        NETWORKS
            .register(
                "network-tests",
                Arc::new(Stubborn {
                    name: "stubborn",
                    held,
                    unlistable,
                }),
            )
            .unwrap();
    }

    fn holding(name: &'static str, held: Vec<NetworkSegment>) -> Arc<FakeNetworks> {
        registered(FakeNetworks {
            name,
            held: Mutex::new(held),
            ..FakeNetworks::default()
        })
    }

    fn draft(name: &str, vlan: u16) -> NetworkDraft {
        NetworkDraft {
            name: name.to_owned(),
            fields: NetworkSettings {
                vlan: Some(vlan),
                subnet: Some(format!("10.0.{vlan}.0/24")),
                ..NetworkSettings::default()
            },
        }
    }

    fn query(filter: NetworkFilter) -> Query<NetworkItem> {
        Query::<NetworkItem> {
            cursor: None,
            limit: None,
            q: None,
            filter,
            sort: None,
        }
    }

    async fn listing() -> Page<NetworkItem> {
        NetworkItem::list(query(NetworkFilter::default()), &ctx(false))
            .await
            .unwrap()
    }

    async fn listed() -> Vec<NetworkItem> {
        listing().await.items
    }

    pub(crate) async fn named(name: &str) -> Option<NetworkItem> {
        let filter = NetworkFilter {
            name: Some(name.to_owned()),
            ..NetworkFilter::default()
        };
        NetworkItem::list(query(filter), &ctx(false))
            .await
            .unwrap()
            .items
            .pop()
    }

    pub(crate) async fn key(name: &str) -> NetworkKey {
        NetworkKey {
            id: named(name).await.unwrap().id,
        }
    }

    fn vlan_changes(vlan: u16) -> NetworkChanges {
        NetworkChanges {
            settings: NetworkSettings {
                vlan: Some(vlan),
                ..NetworkSettings::default()
            },
            ..NetworkChanges::default()
        }
    }

    fn page_ids(page: &Page<NetworkItem>) -> Vec<&str> {
        page.findings.iter().map(|f| f.id.as_str()).collect()
    }

    fn ids(network: &NetworkItem) -> Vec<&str> {
        network
            .health
            .findings
            .iter()
            .map(|f| f.id.as_str())
            .collect()
    }

    fn applied(mutation: Mutation<NetworkItem>) -> NetworkItem {
        match mutation {
            Mutation::Applied { value } => value,
            other @ (Mutation::Plan { .. } | Mutation::Unknown) => {
                panic!("expected applied, got {other:?}")
            }
        }
    }

    #[test]
    #[serial_test::serial(network_providers)]
    fn with_no_provider_a_created_network_is_unrealized_with_a_remedy() {
        in_db(async || {
            reset();
            let network = applied(
                NetworkItem::create(draft("lab", 30), &ctx(false))
                    .await
                    .unwrap(),
            );
            assert_eq!(network.health.state, HealthState::Degraded);
            assert_eq!(ids(&network), vec!["network.unrealized"]);
            assert!(!network.health.findings[0].remediation.is_empty());
            let all = listed().await;
            assert_eq!(all.len(), 1);
            assert_eq!(all[0].health.state, HealthState::Degraded);
            reset();
        });
    }

    #[test]
    #[serial_test::serial(network_providers)]
    fn reads_aggregate_every_provider_and_writes_fan_out_to_each() {
        in_db(async || {
            reset();
            let router = holding("router", vec![iot()]);
            let ap = holding("ap", vec![iot()]);
            refresh::<NetworkItem>().await;
            let all = listed().await;
            assert_eq!(all.len(), 1);
            assert_eq!(all[0].health.state, HealthState::Ok);
            let changes = vlan_changes(0);
            let patched = applied(
                NetworkItem::patch(key("iot").await, changes, &ctx(false))
                    .await
                    .unwrap(),
            );
            assert_eq!(patched.network.vlan, None);
            assert_eq!(patched.network.subnet, iot().subnet);
            assert_eq!(patched.health.state, HealthState::Ok);
            NetworkItem::delete(key("iot").await, &ctx(false))
                .await
                .unwrap();
            for fake in [&router, &ap] {
                assert_eq!(fake.calls(), vec!["upsert iot", "remove iot"]);
            }
            assert!(
                NetworkItem::get(NetworkKey { id: patched.id }, &ctx(false))
                    .await
                    .is_err()
            );
            reset();
        });
    }

    #[test]
    #[serial_test::serial(network_providers)]
    fn patch_and_delete_reach_only_the_providers_that_list_the_item() {
        in_db(async || {
            reset();
            let router = holding("router", vec![iot()]);
            let ap = holding("ap", Vec::new());
            refresh::<NetworkItem>().await;
            let changes = vlan_changes(0);
            NetworkItem::patch(key("iot").await, changes, &ctx(false))
                .await
                .unwrap();
            NetworkItem::delete(key("iot").await, &ctx(false))
                .await
                .unwrap();
            NetworkItem::create(draft("lab", 30), &ctx(false))
                .await
                .unwrap();
            assert_eq!(
                router.calls(),
                vec!["upsert iot", "remove iot", "upsert lab"]
            );
            assert_eq!(ap.calls(), vec!["upsert lab"]);
            reset();
        });
    }

    #[test]
    #[serial_test::serial(network_providers)]
    fn patching_a_network_no_provider_lists_reaches_every_provider() {
        in_db(async || {
            reset();
            NetworkItem::create(draft("lab", 30), &ctx(false))
                .await
                .unwrap();
            let router = holding("router", Vec::new());
            let ap = holding("ap", Vec::new());
            refresh::<NetworkItem>().await;
            let changes = vlan_changes(31);
            let patched = applied(
                NetworkItem::patch(key("lab").await, changes, &ctx(false))
                    .await
                    .unwrap(),
            );
            assert_eq!(patched.health.state, HealthState::Ok);
            for fake in [&router, &ap] {
                assert_eq!(fake.calls(), vec!["upsert lab"]);
            }
            reset();
        });
    }

    #[test]
    #[serial_test::serial(network_providers)]
    fn an_item_carries_a_uuid_id_and_its_name_and_a_padded_ssid_is_trimmed() {
        in_db(async || {
            reset();
            let mut lab = draft("lab", 30);
            lab.fields.wifi = Some(WifiBroadcast {
                ssid: "  things  ".into(),
            });
            let created = applied(NetworkItem::create(lab, &ctx(false)).await.unwrap());
            assert_eq!(
                created.network.wifi.as_ref().map(|w| w.ssid.as_str()),
                Some("things")
            );
            assert!(utils::id::is_uuidv7(&created.id));
            let got = NetworkItem::get(
                NetworkKey {
                    id: created.id.clone(),
                },
                &ctx(false),
            )
            .await
            .unwrap();
            assert_eq!(got.network.name, "lab");
            let shown = serde_json::to_value(listed().await.remove(0)).unwrap();
            assert_eq!(shown["id"], created.id.as_str());
            assert_eq!(shown["name"], "lab");
            reset();
        });
    }

    #[test]
    #[serial_test::serial(network_providers)]
    fn a_dry_run_plans_without_naming_providers_and_calls_none() {
        in_db(async || {
            reset();
            let router = holding("router", Vec::new());
            let Mutation::Plan { plan } = NetworkItem::create(draft("lab", 30), &ctx(true))
                .await
                .unwrap()
            else {
                panic!("expected a plan");
            };
            let planned = serde_json::to_string(&plan).unwrap();
            assert!(planned.contains("upsert"));
            assert!(planned.contains("via 1 provider"));
            assert!(!planned.contains("router"));
            assert!(router.calls().is_empty());
            reset();
        });
    }

    #[test]
    #[serial_test::serial(network_providers)]
    fn a_write_every_provider_refused_is_not_recorded_and_bad_fields_are_refused() {
        in_db(async || {
            reset();
            let _registered = registered(FakeNetworks {
                name: "switch",
                fail: true,
                ..FakeNetworks::default()
            });
            let network = applied(
                NetworkItem::create(draft("lab", 30), &ctx(false))
                    .await
                    .unwrap(),
            );
            assert_eq!(network.health.state, HealthState::Degraded);
            assert_eq!(ids(&network), vec!["network.refused"]);
            assert!(!network.health.findings[0].cause.contains("switch"));
            assert!(named("lab").await.is_none());
            CACHE.forget();
            refresh::<NetworkItem>().await;
            assert!(listed().await.is_empty());
            let error = NetworkItem::create(draft("guest", 5000), &ctx(false))
                .await
                .unwrap_err();
            let field = error
                .downcast_ref::<contract::OrcaError>()
                .and_then(|e| e.field.clone());
            assert_eq!(field.as_deref(), Some("vlan"));
            reset();
        });
    }

    #[test]
    #[serial_test::serial(network_providers)]
    fn a_refused_delete_keeps_the_item_and_says_retry_the_delete() {
        in_db(async || {
            reset();
            stubborn(vec![iot()], false);
            refresh::<NetworkItem>().await;
            let kept = applied(
                NetworkItem::delete(key("iot").await, &ctx(false))
                    .await
                    .unwrap(),
            );
            assert_eq!(ids(&kept), vec!["network.refused"]);
            let remedy = serde_json::to_string(&kept.health.findings[0].remediation).unwrap();
            assert!(remedy.contains("Retry the delete"));
            assert!(!remedy.contains("stubborn"));
            assert!(
                NetworkItem::get(
                    NetworkKey {
                        id: kept.id.clone()
                    },
                    &ctx(false)
                )
                .await
                .is_ok()
            );
            reset();
        });
    }

    #[test]
    #[serial_test::serial(network_providers)]
    fn two_simultaneous_creates_of_one_name_apply_once() {
        in_db(async || {
            reset();
            let router = holding("router", Vec::new());
            let (first_ctx, second_ctx) = (ctx(false), ctx(false));
            let (first, second) = tokio::join!(
                NetworkItem::create(draft("lab", 30), &first_ctx),
                NetworkItem::create(draft("lab", 31), &second_ctx),
            );
            assert_eq!(usize::from(first.is_ok()) + usize::from(second.is_ok()), 1);
            assert_eq!(router.calls(), vec!["upsert lab"]);
            assert_eq!(listed().await.len(), 1);
            reset();
        });
    }

    #[test]
    #[serial_test::serial(network_providers)]
    fn desired_state_survives_a_restart() {
        in_db(async || {
            reset();
            NetworkItem::create(draft("lab", 30), &ctx(false))
                .await
                .unwrap();
            let _router = holding("router", vec![iot()]);
            NetworkItem::create(draft("guest", 40), &ctx(false))
                .await
                .unwrap();
            CACHE.forget();
            let cold = listing().await;
            assert_eq!(cold.items.len(), 2);
            assert_eq!(page_ids(&cold), vec!["network.refreshing"]);
            assert!(cold.items.iter().all(|n| ids(n).is_empty()));
            refresh::<NetworkItem>().await;
            let warm = listed().await;
            let lab = warm.iter().find(|n| n.network.name == "lab").unwrap();
            assert_eq!(ids(lab), vec!["network.unrealized"]);
            let remedy = serde_json::to_string(&lab.health.findings[0].remediation).unwrap();
            assert!(remedy.contains("Patch or retry"));
            let guest = warm.iter().find(|n| n.network.name == "guest").unwrap();
            assert_eq!(guest.health.state, HealthState::Ok);
            assert!(warm.iter().any(|n| n.network.name == "iot"));
            reset();
        });
    }

    #[test]
    #[serial_test::serial(network_providers)]
    fn providers_disagreeing_on_a_name_is_drift_without_naming_them() {
        in_db(async || {
            reset();
            let mut other = iot();
            other.vlan = Some(30);
            let _alpha = holding("alpha", vec![iot()]);
            let _bravo = holding("bravo", vec![other]);
            refresh::<NetworkItem>().await;
            let all = listed().await;
            assert_eq!(all.len(), 1);
            assert_eq!(ids(&all[0]), vec!["network.drift"]);
            let shown = serde_json::to_string(&all[0].health).unwrap();
            assert!(!shown.contains("alpha"));
            assert!(!shown.contains("bravo"));
            reset();
        });
    }

    #[test]
    #[serial_test::serial(network_providers)]
    fn an_invalid_provider_item_is_a_finding_and_is_not_served() {
        in_db(async || {
            reset();
            let bad = NetworkSegment {
                name: "rm -rf /".into(),
                vlan: None,
                subnet: None,
                wifi: None,
            };
            let _router = holding("router", vec![iot(), bad]);
            refresh::<NetworkItem>().await;
            let page = listing().await;
            assert_eq!(page.items.len(), 1);
            assert_eq!(page.items[0].network.name, "iot");
            assert!(ids(&page.items[0]).is_empty());
            assert_eq!(page_ids(&page), vec!["network.invalid"]);
            let shown = serde_json::to_string(&page).unwrap();
            assert!(!shown.contains("rm -rf"));
            reset();
        });
    }

    #[test]
    #[serial_test::serial(network_providers)]
    fn a_provider_listed_network_keeps_one_id_across_reads_and_renames() {
        in_db(async || {
            reset();
            let router = holding("router", vec![iot()]);
            refresh::<NetworkItem>().await;
            let first = named("iot").await.unwrap().id;
            CACHE.forget();
            refresh::<NetworkItem>().await;
            assert_eq!(named("iot").await.unwrap().id, first);
            let renamed = applied(
                NetworkItem::patch(
                    NetworkKey { id: first.clone() },
                    NetworkChanges {
                        name: Some("things".into()),
                        ..NetworkChanges::default()
                    },
                    &ctx(false),
                )
                .await
                .unwrap(),
            );
            assert_eq!(renamed.id, first);
            assert_eq!(renamed.network.name, "things");
            assert_eq!(router.calls(), vec!["upsert things", "remove iot"]);
            assert_eq!(named("things").await.unwrap().id, first);
            assert!(named("iot").await.is_none());
            reset();
        });
    }

    #[test]
    #[serial_test::serial(network_providers)]
    fn a_provider_whose_list_fails_is_a_page_finding() {
        in_db(async || {
            reset();
            let _router = holding("router", vec![iot()]);
            stubborn(Vec::new(), true);
            refresh::<NetworkItem>().await;
            let page = listing().await;
            assert_eq!(page.items.len(), 1);
            assert!(ids(&page.items[0]).is_empty());
            assert_eq!(page_ids(&page), vec!["network.unlisted"]);
            assert!(!page.findings[0].cause.contains("stubborn"));
            reset();
        });
    }

    #[test]
    #[serial_test::serial(network_providers)]
    fn registering_a_provider_invalidates_the_cache() {
        in_db(async || {
            reset();
            let _router = holding("router", vec![iot()]);
            refresh::<NetworkItem>().await;
            assert_eq!(listed().await.len(), 1);
            let mut guest = iot();
            guest.name = "guest".into();
            let _ap = holding("ap", vec![guest]);
            assert!(listed().await.is_empty());
            refresh::<NetworkItem>().await;
            assert_eq!(listed().await.len(), 2);
            NETWORKS.deregister("ap");
            assert!(listed().await.is_empty());
            reset();
        });
    }
}
