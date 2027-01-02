use std::sync::Arc;

use anyhow::Result;
use serde::Serialize;
use serde::de::DeserializeOwned;
use utils::json::JsonRpcValue;
use utils::op_wire::{decode_args, encode_reply, op_error, op_failed};

use crate::BoxFuture;
use crate::api::parse_json;
#[cfg(feature = "in-process")]
use crate::provider_registry::ProviderRegistryError;
use crate::provider_registry::{NamedProvider, ProviderRegistry};

pub const NETWORK_DOMAIN: &str = "network";
pub const RULE_DOMAIN: &str = "rule";

#[orca_macros::object(eq, description = "The Wi-Fi broadcast onto a network.")]
pub struct WifiBroadcast {
    #[orca(description = "The SSID clients join.")]
    pub ssid: String,
}

impl crate::patch::Blank for WifiBroadcast {
    fn is_blank(&self) -> bool {
        crate::patch::Blank::is_blank(&self.ssid)
    }
}

impl crate::patch::Trim for WifiBroadcast {
    fn trimmed(self) -> Self {
        Self {
            ssid: crate::patch::Trim::trimmed(self.ssid),
        }
    }
}

#[orca_macros::object(
    eq,
    description = "A network: its VLAN, its subnet and the Wi-Fi broadcast onto it.",
    patch(
        name = NetworkChanges,
        description = "The network fields to set; an omitted field is left as it is."
    ),
    settings(name = NetworkSettings, description = "A network's VLAN, subnet and Wi-Fi."),
    draft(
        name = NetworkDraft,
        description = "A new network: its name, VLAN, subnet and Wi-Fi."
    ),
)]
pub struct NetworkSegment {
    #[orca(
        default,
        skip_if = "String::is_empty",
        description = "The network's name; rules address it by this name.",
        required(trim),
        patch(
            only,
            trim,
            description = "A new name; rules that use the network follow it."
        )
    )]
    pub name: String,
    #[orca(
        optional,
        description = "The 802.1Q VLAN tag, 1 to 4094.",
        patch(
            clear_empty,
            description = "The VLAN tag, 1 to 4094; 0 removes the tag."
        )
    )]
    pub vlan: Option<u16>,
    #[orca(
        optional,
        description = "The subnet in CIDR form, e.g. `10.0.20.0/24`.",
        patch(
            clear_empty,
            trim,
            description = "The subnet in CIDR form; an empty value removes it."
        )
    )]
    pub subnet: Option<String>,
    #[orca(
        optional,
        patch(
            clear_empty,
            trim,
            parse = parse_json::<WifiBroadcast>,
            description = "The Wi-Fi as JSON, e.g. `{\"ssid\":\"things\"}`; an empty SSID removes it."
        )
    )]
    pub wifi: Option<WifiBroadcast>,
}

#[orca_macros::object(
    args,
    copy,
    eq,
    ord,
    default,
    rename_all = "kebab-case",
    description = "What a rule does with the traffic it matches."
)]
pub enum TrafficRuleKind {
    Allow,
    Deny,
    NatIn,
    NatOut,
    #[default]
    #[orca(other)]
    Unknown,
}

#[orca_macros::object(
    args,
    copy,
    eq,
    default,
    rename_all = "kebab-case",
    description = "What one side of a rule names."
)]
pub enum PeerKind {
    Workload,
    Network,
    Internet,
    #[default]
    #[orca(other)]
    Unknown,
}

#[orca_macros::object(
    eq,
    default,
    description = "One side of a rule, by name: a workload, a network, or the internet."
)]
pub struct TrafficRulePeer {
    pub kind: PeerKind,
    #[orca(
        optional,
        description = "The name of the workload or network; unset for the internet."
    )]
    pub name: Option<String>,
    #[orca(
        optional,
        description = "The id of the workload or network; core records it on write and follows it across renames."
    )]
    pub id: Option<utils::id::Id>,
}

#[orca_macros::object(
    eq,
    default,
    description = "A firewall or NAT rule between two named peers.",
    patch(
        name = RuleChanges,
        description = "The rule fields to set; an omitted field is left as it is."
    ),
    draft(
        name = RuleDraft,
        description = "A new rule: its name, what it does, its peers and its ports."
    ),
)]
pub struct TrafficRule {
    #[orca(
        default,
        skip_if = "String::is_empty",
        description = "The rule's name.",
        required(trim)
    )]
    pub name: String,
    #[orca(patch)]
    pub kind: TrafficRuleKind,
    #[orca(patch(
        parse = parse_json::<TrafficRulePeer>,
        description = "The source as JSON, e.g. `{\"kind\":\"network\",\"name\":\"iot\"}`."
    ))]
    pub from: TrafficRulePeer,
    #[orca(patch(
        parse = parse_json::<TrafficRulePeer>,
        description = "The destination as JSON, e.g. `{\"kind\":\"internet\"}`."
    ))]
    pub to: TrafficRulePeer,
    #[orca(
        default,
        description = "The destination ports; empty means every port.",
        patch(
            value_delimiter = ',',
            description = "The destination ports, comma-separated; an empty list means every port."
        )
    )]
    pub ports: Vec<u16>,
}

#[orca_macros::object(
    eq,
    description = "A rule as a provider receives it: each side resolved by core to addresses. An empty side means any address."
)]
pub struct ResolvedTrafficRule {
    pub rule: TrafficRule,
    #[orca(default)]
    pub from_addresses: Vec<String>,
    #[orca(default)]
    pub to_addresses: Vec<String>,
}

#[orca_macros::object(verbatim, description = "The arguments of a remove call.")]
pub struct RemoveArgs {
    pub name: String,
}

pub trait ProviderWire: Serialize + DeserializeOwned + Clone + Send + Sync + 'static {}

impl<T> ProviderWire for T where T: Serialize + DeserializeOwned + Clone + Send + Sync + 'static {}

#[orca_macros::seam(
    description = "Lists the items of one kind a provider holds and applies writes to them where the provider decides.",
    software,
    bind(
        domain = NETWORK_DOMAIN,
        feeds = "networks",
        register = register_network,
        deregister = deregister_network,
        Item = NetworkSegment,
        Write = NetworkSegment
    ),
    bind(
        domain = RULE_DOMAIN,
        feeds = "rules",
        register = register_rule,
        deregister = deregister_rule,
        Item = TrafficRule,
        Write = ResolvedTrafficRule
    ),
    bind(
        domain = crate::device::DEVICE_DOMAIN,
        feeds = "devices",
        register = crate::device::register_device,
        deregister = crate::device::deregister_device,
        Item = crate::device::DeviceReport,
        Write = crate::device::DeviceReport
    ),
    bind(
        domain = crate::automation::AUTOMATION_DOMAIN,
        feeds = "automations",
        register = crate::automation::register_automation,
        deregister = crate::automation::deregister_automation,
        Item = crate::automation::Automation,
        Write = crate::automation::Automation
    ),
    bind(
        domain = crate::area::AREA_DOMAIN,
        feeds = "areas",
        register = crate::area::register_area,
        deregister = crate::area::deregister_area,
        Item = crate::area::Area,
        Write = crate::area::Area
    ),
)]
pub trait ItemProvider: Send + Sync {
    type Item: ProviderWire;
    type Write: ProviderWire;

    fn name(&self) -> &str;

    fn list(&self) -> BoxFuture<'_, Result<Vec<Self::Item>>>;

    fn upsert<'a>(&'a self, write: &'a Self::Write) -> BoxFuture<'a, Result<()>>;

    #[orca(named)]
    fn remove<'a>(&'a self, name: &'a str) -> BoxFuture<'a, Result<()>>;
}

pub trait NetworkProvider: ItemProvider<Item = NetworkSegment, Write = NetworkSegment> {}

impl<T: ItemProvider<Item = NetworkSegment, Write = NetworkSegment> + ?Sized> NetworkProvider
    for T
{
}

pub trait RuleProvider: ItemProvider<Item = TrafficRule, Write = ResolvedTrafficRule> {}

impl<T: ItemProvider<Item = TrafficRule, Write = ResolvedTrafficRule> + ?Sized> RuleProvider for T {}

pub type SharedSeam<I, W> = Arc<dyn ItemProvider<Item = I, Write = W>>;

pub static NETWORKS: ProviderRegistry<
    dyn ItemProvider<Item = NetworkSegment, Write = NetworkSegment>,
> = ProviderRegistry::empty();
pub static RULES: ProviderRegistry<
    dyn ItemProvider<Item = TrafficRule, Write = ResolvedTrafficRule>,
> = ProviderRegistry::empty();

#[cfg(feature = "in-process")]
fn register_network(
    owner: &str,
    provider: SharedSeam<NetworkSegment, NetworkSegment>,
) -> Result<(), ProviderRegistryError> {
    NETWORKS.register(owner, provider)
}

#[cfg(feature = "in-process")]
fn deregister_network(name: &str) -> bool {
    NETWORKS.deregister(name)
}

#[cfg(feature = "in-process")]
fn register_rule(
    owner: &str,
    provider: SharedSeam<TrafficRule, ResolvedTrafficRule>,
) -> Result<(), ProviderRegistryError> {
    RULES.register(owner, provider)
}

#[cfg(feature = "in-process")]
fn deregister_rule(name: &str) -> bool {
    RULES.deregister(name)
}

impl<I: ProviderWire, W: ProviderWire> NamedProvider for dyn ItemProvider<Item = I, Write = W> {
    fn provider_name(&self) -> &str {
        self.name()
    }
}

pub async fn dispatch_op<S: ItemProvider + ?Sized>(
    seam: &S,
    op: &str,
    args: JsonRpcValue,
) -> Result<JsonRpcValue, JsonRpcValue> {
    match op {
        ItemProviderSeam::LIST => encode_reply(&seam.list().await.map_err(op_failed)?),
        ItemProviderSeam::UPSERT => {
            let write: S::Write = decode_args(op, args)?;
            seam.upsert(&write).await.map_err(op_failed)?;
            encode_reply(&())
        }
        ItemProviderSeam::REMOVE => {
            let RemoveArgs { name } = decode_args(op, args)?;
            seam.remove(&name).await.map_err(op_failed)?;
            encode_reply(&())
        }
        other => Err(op_error(format!("unknown provider op: {other}"))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::IsEmpty;
    use crate::patch::Apply;
    use crate::testing::{FakeNetworks, iot};

    #[test]
    fn network_changes_clear_blank_values_and_trim_the_name() {
        let mut network = NetworkSegment {
            name: "iot".to_owned(),
            vlan: Some(20),
            subnet: Some("10.0.20.0/24".to_owned()),
            wifi: Some(WifiBroadcast {
                ssid: "things".to_owned(),
            }),
        };
        NetworkChanges {
            name: Some(" lab ".to_owned()),
            settings: NetworkSettings {
                vlan: Some(0),
                subnet: Some(" ".to_owned()),
                wifi: Some(WifiBroadcast {
                    ssid: " ".to_owned(),
                }),
            },
        }
        .apply(&mut network);
        assert_eq!(
            network,
            NetworkSegment {
                name: "lab".to_owned(),
                vlan: None,
                subnet: None,
                wifi: None,
            }
        );
        assert!(NetworkChanges::default().is_empty());
    }

    #[tokio::test]
    async fn dispatch_runs_every_op_over_the_wire() {
        let seam = FakeNetworks {
            name: "router",
            ..FakeNetworks::default()
        };
        let network = serde_json::to_value(iot()).unwrap();
        dispatch_op(&seam, ItemProviderSeam::UPSERT, network)
            .await
            .unwrap();
        let listed = dispatch_op(&seam, ItemProviderSeam::LIST, serde_json::json!({}))
            .await
            .unwrap();
        assert_eq!(
            serde_json::from_value::<Vec<NetworkSegment>>(listed).unwrap(),
            vec![iot()]
        );
        dispatch_op(
            &seam,
            ItemProviderSeam::REMOVE,
            serde_json::json!({ "name": "iot" }),
        )
        .await
        .unwrap();
        assert!(seam.held().is_empty());
        assert!(
            dispatch_op(&seam, "rename", serde_json::json!({}))
                .await
                .is_err()
        );
    }

    #[test]
    fn rule_kinds_are_kebab_case_with_an_unknown_fallback() {
        assert_eq!(
            serde_json::to_value(TrafficRuleKind::NatIn).unwrap(),
            serde_json::json!("nat-in")
        );
        assert_eq!(
            serde_json::from_value::<TrafficRuleKind>(serde_json::json!("redirect")).unwrap(),
            TrafficRuleKind::Unknown
        );
    }

    #[cfg(feature = "in-process")]
    #[tokio::test]
    async fn a_plugin_proxy_round_trips_every_op() {
        let plugin: Arc<FakeNetworks> = Arc::new(FakeNetworks {
            name: "router",
            ..FakeNetworks::default()
        });
        let served = Arc::clone(&plugin);
        let invoke: crate::backend_thunk::InvokeThunk = Arc::new(move |op: &str, args, _call| {
            tokio::runtime::Handle::current().block_on(dispatch_op(served.as_ref(), op, args))
        });
        let proxy = ItemProviderProxy::<NetworkSegment, NetworkSegment> {
            name: "router".into(),
            invoke,
            domain: NETWORK_DOMAIN,
            wire: std::marker::PhantomData,
        };
        proxy.upsert(&iot()).await.unwrap();
        assert_eq!(proxy.list().await.unwrap(), vec![iot()]);
        proxy.remove("iot").await.unwrap();
        assert!(plugin.held().is_empty());
    }
}
