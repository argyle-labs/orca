use std::cmp::Ordering;

use anyhow::Result;
use contract::ToolCtx;
use contract::api::{Health, HealthState, IsEmpty, Mutation, parse_json};
use contract::network::{NETWORKS, NetworkSegment, ProviderRegistry, WifiBroadcast};
use contract::paging::Page;
use contract::resource::{Query, Resource};
use utils::BoxFuture;

use crate::provided::{self, Provided, ProvidedCache, invalid_field, json, paged, set};

static CACHE: ProvidedCache<NetworkSegment> = ProvidedCache::empty();

#[derive::orca_struct(
    description = "A network: its VLAN, its subnet and its Wi-Fi. Writing one applies it through every registered network provider, and each provider decides where it lands."
)]
pub struct NetworkItem {
    #[orca(description = "The network's name.")]
    pub id: String,
    #[orca(flatten)]
    pub network: Network,
    pub health: Health,
}

#[derive::orca_struct(args, default, description = "Which networks a list returns.")]
pub struct NetworkFilter {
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
        self.vlan.is_none() && self.ssid.is_none() && self.health.is_none()
    }
}

#[derive::orca_struct(args, copy, eq, description = "What a network list is ordered by.")]
pub enum NetworkSortKey {
    Name,
    Vlan,
}

#[derive::orca_struct(args, description = "Address a network by its name.")]
pub struct NetworkKey {
    #[arg(long)]
    pub id: String,
}

#[derive::orca_struct(args, description = "A new network: its name, VLAN, subnet and Wi-Fi.")]
pub struct NetworkDraft {
    #[arg(long)]
    #[orca(description = "The network's name; rules address it by this name.")]
    pub name: String,
    #[command(flatten)]
    #[orca(flatten)]
    pub fields: NetworkChanges,
}

#[derive::orca_struct(
    args,
    default,
    description = "The network fields to set; an omitted field is left as it is."
)]
pub struct NetworkChanges {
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
            let networks: Vec<Self> = provided::items::<Self>()
                .await
                .into_iter()
                .filter(|n| n.matches(&query.filter))
                .collect();
            Ok(paged(networks, &query, Self::order, |n| {
                [
                    n.id.as_str(),
                    n.network.subnet.as_deref().unwrap_or_default(),
                    n.network.wifi.as_ref().map_or("", |w| w.ssid.as_str()),
                ]
            }))
        })
    }

    fn get(key: NetworkKey, _ctx: &ToolCtx) -> BoxFuture<'_, Result<Self>> {
        Box::pin(async move { provided::item::<Self>(&key.id).await })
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
            provided::patch::<Self>(&key.id, args, ctx, |network| changes.applied(network)).await
        })
    }

    fn delete(key: NetworkKey, ctx: &ToolCtx) -> BoxFuture<'_, Result<Mutation<Self>>> {
        Box::pin(async move { provided::delete::<Self>(&key.id, json(&key), ctx).await })
    }

    fn select(filter: NetworkFilter, _ctx: &ToolCtx) -> BoxFuture<'_, Result<Vec<String>>> {
        Box::pin(async move {
            Ok(provided::items::<Self>()
                .await
                .into_iter()
                .filter(|n| n.matches(&filter))
                .map(|n| n.id)
                .collect())
        })
    }
}

impl Provided for NetworkItem {
    type Spec = NetworkSegment;
    type Write = NetworkSegment;

    fn registry() -> &'static ProviderRegistry<NetworkSegment, NetworkSegment> {
        &NETWORKS
    }

    fn cache() -> &'static ProvidedCache<NetworkSegment> {
        &CACHE
    }

    fn name(spec: &NetworkSegment) -> &str {
        &spec.name
    }

    fn build(spec: NetworkSegment, health: Health) -> Self {
        Self {
            id: spec.name.clone(),
            network: spec,
            health,
        }
    }

    fn validate(spec: &NetworkSegment) -> Result<()> {
        if !is_name(&spec.name) {
            return Err(invalid_field(
                "name",
                format!("`{}` is not a network name", spec.name),
            ));
        }
        if spec.vlan.is_some_and(|tag| !(1..=4094).contains(&tag)) {
            return Err(invalid_field("vlan", "give a VLAN tag from 1 to 4094"));
        }
        if let Some(subnet) = spec.subnet.as_deref().filter(|s| !is_cidr(s)) {
            return Err(invalid_field(
                "subnet",
                format!("`{subnet}` is not a subnet in CIDR form"),
            ));
        }
        if spec
            .wifi
            .as_ref()
            .is_some_and(|w| !(1..=32).contains(&w.ssid.len()))
        {
            return Err(invalid_field("wifi", "give an SSID of 1 to 32 bytes"));
        }
        Ok(())
    }

    fn resolve(spec: &NetworkSegment) -> BoxFuture<'_, Result<NetworkSegment>> {
        Box::pin(async move { Ok(spec.clone()) })
    }
}

impl NetworkItem {
    fn matches(&self, filter: &NetworkFilter) -> bool {
        filter.vlan.is_none_or(|v| self.network.vlan == Some(v))
            && filter
                .ssid
                .as_deref()
                .is_none_or(|s| self.network.wifi.as_ref().is_some_and(|w| w.ssid == s))
            && filter.health.is_none_or(|h| h == self.health.state)
    }

    fn order(&self, other: &Self, key: NetworkSortKey) -> Ordering {
        match key {
            NetworkSortKey::Name => self.id.cmp(&other.id),
            NetworkSortKey::Vlan => self.network.vlan.cmp(&other.network.vlan),
        }
    }
}

impl NetworkChanges {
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
                Some(wifi) => Some(wifi),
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

    use contract::network::ProviderSeam;

    use super::*;
    use crate::provided::test_support::ctx;

    #[derive(Default)]
    pub(crate) struct FakeNetworks {
        pub(crate) name: &'static str,
        pub(crate) held: Mutex<Vec<NetworkSegment>>,
        pub(crate) calls: Mutex<Vec<String>>,
        pub(crate) fail: bool,
    }

    impl ProviderSeam for FakeNetworks {
        type Item = NetworkSegment;
        type Write = NetworkSegment;

        fn provider(&self) -> &str {
            self.name
        }

        fn list(&self) -> BoxFuture<'_, Result<Vec<NetworkSegment>>> {
            let held = self.held.lock().map(|h| h.clone()).unwrap_or_default();
            Box::pin(async move { Ok(held) })
        }

        fn upsert<'a>(&'a self, write: &'a NetworkSegment) -> BoxFuture<'a, Result<()>> {
            self.record(format!("upsert {}", write.name));
            let fail = self.fail;
            Box::pin(async move {
                if fail {
                    anyhow::bail!("switch offline")
                }
                Ok(())
            })
        }

        fn remove<'a>(&'a self, name: &'a str) -> BoxFuture<'a, Result<()>> {
            self.record(format!("remove {name}"));
            Box::pin(async { Ok(()) })
        }
    }

    impl FakeNetworks {
        fn record(&self, call: String) {
            if let Ok(mut calls) = self.calls.lock() {
                calls.push(call);
            }
        }

        fn calls(&self) -> Vec<String> {
            self.calls.lock().map(|c| c.clone()).unwrap_or_default()
        }
    }

    pub(crate) fn registered(fake: FakeNetworks) -> Arc<FakeNetworks> {
        let fake = Arc::new(fake);
        NETWORKS.register(fake.clone());
        fake
    }

    pub(crate) fn reset() {
        for seam in NETWORKS.providers() {
            NETWORKS.deregister(seam.provider());
        }
        CACHE.forget();
    }

    pub(crate) fn iot() -> NetworkSegment {
        NetworkSegment {
            name: "iot".into(),
            vlan: Some(20),
            subnet: Some("10.0.20.0/24".into()),
            wifi: Some(WifiBroadcast {
                ssid: "things".into(),
            }),
        }
    }

    fn draft(name: &str, vlan: u16) -> NetworkDraft {
        NetworkDraft {
            name: name.to_owned(),
            fields: NetworkChanges {
                vlan: Some(vlan),
                subnet: Some(format!("10.0.{vlan}.0/24")),
                ..NetworkChanges::default()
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

    fn applied(mutation: Mutation<NetworkItem>) -> NetworkItem {
        match mutation {
            Mutation::Applied { value } => value,
            other => panic!("expected applied, got {other:?}"),
        }
    }

    #[tokio::test]
    #[serial_test::serial(network_providers)]
    async fn with_no_provider_a_created_network_is_unrealized_with_a_remedy() {
        reset();
        let network = applied(
            NetworkItem::create(draft("lab", 30), &ctx(false))
                .await
                .unwrap(),
        );
        assert_eq!(network.health.state, HealthState::Degraded);
        assert_eq!(network.health.findings[0].id, "network.unrealized");
        assert!(!network.health.findings[0].remediation.is_empty());
        let listed = NetworkItem::list(query(NetworkFilter::default()), &ctx(false))
            .await
            .unwrap();
        assert_eq!(listed.items.len(), 1);
        assert_eq!(listed.items[0].health.state, HealthState::Degraded);
        reset();
    }

    #[tokio::test]
    #[serial_test::serial(network_providers)]
    async fn reads_aggregate_every_provider_and_writes_fan_out_to_each() {
        reset();
        let router = registered(FakeNetworks {
            name: "router",
            held: Mutex::new(vec![iot()]),
            ..FakeNetworks::default()
        });
        let ap = registered(FakeNetworks {
            name: "ap",
            held: Mutex::new(vec![iot()]),
            ..FakeNetworks::default()
        });
        let all = NetworkItem::list(query(NetworkFilter::default()), &ctx(false))
            .await
            .unwrap();
        assert_eq!(all.items.len(), 1);
        assert_eq!(all.items[0].health.state, HealthState::Ok);
        let changes = NetworkChanges {
            vlan: Some(0),
            ..NetworkChanges::default()
        };
        let patched = applied(
            NetworkItem::patch(NetworkKey { id: "iot".into() }, changes, &ctx(false))
                .await
                .unwrap(),
        );
        assert_eq!(patched.network.vlan, None);
        assert_eq!(patched.network.subnet, iot().subnet);
        NetworkItem::delete(NetworkKey { id: "iot".into() }, &ctx(false))
            .await
            .unwrap();
        for fake in [&router, &ap] {
            assert_eq!(fake.calls(), vec!["upsert iot", "remove iot"]);
        }
        assert!(
            NetworkItem::get(NetworkKey { id: "iot".into() }, &ctx(false))
                .await
                .is_err()
        );
        reset();
    }

    #[tokio::test]
    #[serial_test::serial(network_providers)]
    async fn a_dry_run_plans_each_provider_and_calls_none() {
        reset();
        let router = registered(FakeNetworks {
            name: "router",
            ..FakeNetworks::default()
        });
        let Mutation::Plan { plan } = NetworkItem::create(draft("lab", 30), &ctx(true))
            .await
            .unwrap()
        else {
            panic!("expected a plan");
        };
        let planned = serde_json::to_string(&plan).unwrap();
        assert!(planned.contains("upsert"));
        assert!(planned.contains("via router"));
        assert!(router.calls().is_empty());
        reset();
    }

    #[tokio::test]
    #[serial_test::serial(network_providers)]
    async fn a_provider_failure_is_a_finding_and_bad_fields_are_refused() {
        reset();
        let _ = registered(FakeNetworks {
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
        assert_eq!(network.health.findings[0].id, "network.refused.switch");
        let error = NetworkItem::create(draft("guest", 5000), &ctx(false))
            .await
            .unwrap_err();
        let field = error
            .downcast_ref::<contract::OrcaError>()
            .and_then(|e| e.field.clone());
        assert_eq!(field.as_deref(), Some("vlan"));
        assert!(
            NetworkItem::create(draft("lab", 30), &ctx(false))
                .await
                .is_err()
        );
        reset();
    }
}
