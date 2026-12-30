use std::sync::Arc;

use anyhow::Result;
use serde::Serialize;
use serde::de::DeserializeOwned;
use utils::json::JsonRpcValue;
use utils::op_wire::{decode_args, encode_reply, op_error, op_failed};

use crate::BoxFuture;
use crate::provider_registry::{NamedProvider, ProviderRegistry, ProviderRegistryError};

pub const NETWORK_DOMAIN: &str = "network";
pub const RULE_DOMAIN: &str = "rule";

#[derive::orca_struct(eq, description = "The Wi-Fi broadcast onto a network.")]
pub struct WifiBroadcast {
    #[orca(description = "The SSID clients join.")]
    pub ssid: String,
}

#[derive::orca_struct(
    eq,
    description = "A network: its VLAN, its subnet and the Wi-Fi broadcast onto it."
)]
pub struct NetworkSegment {
    #[orca(
        default,
        skip_if = "String::is_empty",
        description = "The network's name; rules address it by this name."
    )]
    pub name: String,
    #[orca(optional, description = "The 802.1Q VLAN tag, 1 to 4094.")]
    pub vlan: Option<u16>,
    #[orca(
        optional,
        description = "The subnet in CIDR form, e.g. `10.0.20.0/24`."
    )]
    pub subnet: Option<String>,
    #[orca(optional)]
    pub wifi: Option<WifiBroadcast>,
}

#[derive::orca_struct(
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

#[derive::orca_struct(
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

#[derive::orca_struct(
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

#[derive::orca_struct(
    eq,
    default,
    description = "A firewall or NAT rule between two named peers."
)]
pub struct TrafficRule {
    #[orca(
        default,
        skip_if = "String::is_empty",
        description = "The rule's name."
    )]
    pub name: String,
    pub kind: TrafficRuleKind,
    pub from: TrafficRulePeer,
    pub to: TrafficRulePeer,
    #[orca(
        default,
        description = "The destination ports; empty means every port."
    )]
    pub ports: Vec<u16>,
}

#[derive::orca_struct(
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

#[derive::orca_struct(verbatim, description = "The arguments of a remove call.")]
pub struct RemoveArgs {
    pub name: String,
}

pub trait ProviderWire: Serialize + DeserializeOwned + Clone + Send + Sync + 'static {}

impl<T> ProviderWire for T where T: Serialize + DeserializeOwned + Clone + Send + Sync + 'static {}

#[derive::orca_seam(
    software,
    bind(
        domain = NETWORK_DOMAIN,
        register = register_network,
        deregister = deregister_network,
        Item = NetworkSegment,
        Write = NetworkSegment
    ),
    bind(
        domain = RULE_DOMAIN,
        register = register_rule,
        deregister = deregister_rule,
        Item = TrafficRule,
        Write = ResolvedTrafficRule
    )
)]
pub trait ProviderSeam: Send + Sync {
    type Item: ProviderWire;
    type Write: ProviderWire;

    #[orca_seam(name)]
    fn provider(&self) -> &str;

    fn list(&self) -> BoxFuture<'_, Result<Vec<Self::Item>>>;

    fn upsert<'a>(&'a self, write: &'a Self::Write) -> BoxFuture<'a, Result<()>>;

    #[orca_seam(named)]
    fn remove<'a>(&'a self, name: &'a str) -> BoxFuture<'a, Result<()>>;
}

pub trait NetworkProvider: ProviderSeam<Item = NetworkSegment, Write = NetworkSegment> {}

impl<T: ProviderSeam<Item = NetworkSegment, Write = NetworkSegment> + ?Sized> NetworkProvider
    for T
{
}

pub trait RuleProvider: ProviderSeam<Item = TrafficRule, Write = ResolvedTrafficRule> {}

impl<T: ProviderSeam<Item = TrafficRule, Write = ResolvedTrafficRule> + ?Sized> RuleProvider for T {}

pub type SharedSeam<I, W> = Arc<dyn ProviderSeam<Item = I, Write = W>>;

pub static NETWORKS: ProviderRegistry<
    dyn ProviderSeam<Item = NetworkSegment, Write = NetworkSegment>,
> = ProviderRegistry::empty();
pub static RULES: ProviderRegistry<
    dyn ProviderSeam<Item = TrafficRule, Write = ResolvedTrafficRule>,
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

impl<I: ProviderWire, W: ProviderWire> NamedProvider for dyn ProviderSeam<Item = I, Write = W> {
    fn provider_name(&self) -> &str {
        self.provider()
    }
}

pub async fn dispatch_op<S: ProviderSeam + ?Sized>(
    seam: &S,
    op: &str,
    args: JsonRpcValue,
) -> Result<JsonRpcValue, JsonRpcValue> {
    match op {
        ProviderSeamOp::LIST => encode_reply(&seam.list().await.map_err(op_failed)?),
        ProviderSeamOp::UPSERT => {
            let write: S::Write = decode_args(op, args)?;
            seam.upsert(&write).await.map_err(op_failed)?;
            encode_reply(&())
        }
        ProviderSeamOp::REMOVE => {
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
    use crate::testing::{FakeNetworks, iot};

    #[tokio::test]
    async fn dispatch_runs_every_op_over_the_wire() {
        let seam = FakeNetworks {
            name: "router",
            ..FakeNetworks::default()
        };
        let network = serde_json::to_value(iot()).unwrap();
        dispatch_op(&seam, ProviderSeamOp::UPSERT, network)
            .await
            .unwrap();
        let listed = dispatch_op(&seam, ProviderSeamOp::LIST, serde_json::json!({}))
            .await
            .unwrap();
        assert_eq!(
            serde_json::from_value::<Vec<NetworkSegment>>(listed).unwrap(),
            vec![iot()]
        );
        dispatch_op(
            &seam,
            ProviderSeamOp::REMOVE,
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
        let proxy = ProviderSeamProxy::<NetworkSegment, NetworkSegment> {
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
