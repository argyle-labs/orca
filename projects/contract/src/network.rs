use std::sync::Arc;

use anyhow::Result;
use serde::Serialize;
use serde::de::DeserializeOwned;
use utils::json::JsonRpcValue;
use utils::op_wire::{decode_args, encode_reply, op_error, op_failed};

use crate::BoxFuture;
use crate::api::parse_json;
use crate::provider_registry::{NamedProvider, ProviderRegistry, ProviderRegistryError};

pub const NETWORK_DOMAIN: &str = "network";
pub const RULE_DOMAIN: &str = "rule";
pub const LIST_OP: &str = "list";
pub const UPSERT_OP: &str = "upsert";
pub const REMOVE_OP: &str = "remove";

#[derive::orca_struct(eq, description = "The Wi-Fi broadcast onto a network.")]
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

#[derive::orca_struct(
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
    )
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
    description = "A firewall or NAT rule between two named peers.",
    patch(
        name = RuleChanges,
        description = "The rule fields to set; an omitted field is left as it is."
    ),
    draft(
        name = RuleDraft,
        description = "A new rule: its name, what it does, its peers and its ports."
    )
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

pub trait ProviderSeam: Send + Sync {
    type Item: ProviderWire;
    type Write: ProviderWire;

    fn provider(&self) -> &str;

    fn list(&self) -> BoxFuture<'_, Result<Vec<Self::Item>>>;

    fn upsert<'a>(&'a self, write: &'a Self::Write) -> BoxFuture<'a, Result<()>>;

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

impl<I: ProviderWire, W: ProviderWire> NamedProvider for dyn ProviderSeam<Item = I, Write = W> {
    fn provider_name(&self) -> &str {
        self.provider()
    }
}

#[cfg(feature = "in-process")]
impl<I: ProviderWire, W: ProviderWire> ProviderRegistry<dyn ProviderSeam<Item = I, Write = W>> {
    pub fn register_from_def(
        &self,
        domain: &'static str,
        owner: &str,
        name: String,
        invoke: crate::backend_thunk::InvokeThunk,
    ) -> Result<(), ProviderRegistryError> {
        self.register(
            owner,
            Arc::new(SeamProxy::<I, W> {
                domain,
                name,
                invoke,
                wire: std::marker::PhantomData,
            }),
        )
    }
}

pub async fn dispatch_op<S: ProviderSeam + ?Sized>(
    seam: &S,
    op: &str,
    args: JsonRpcValue,
) -> Result<JsonRpcValue, JsonRpcValue> {
    match op {
        LIST_OP => encode_reply(&seam.list().await.map_err(op_failed)?),
        UPSERT_OP => {
            let write: S::Write = decode_args(op, args)?;
            seam.upsert(&write).await.map_err(op_failed)?;
            encode_reply(&())
        }
        REMOVE_OP => {
            let RemoveArgs { name } = decode_args(op, args)?;
            seam.remove(&name).await.map_err(op_failed)?;
            encode_reply(&())
        }
        other => Err(op_error(format!("unknown provider op: {other}"))),
    }
}

#[cfg(feature = "in-process")]
type WireMarker<I, W> = fn() -> (I, W);

#[cfg(feature = "in-process")]
struct SeamProxy<I, W> {
    domain: &'static str,
    name: String,
    invoke: crate::backend_thunk::InvokeThunk,
    wire: std::marker::PhantomData<WireMarker<I, W>>,
}

#[cfg(feature = "in-process")]
impl<I: ProviderWire, W: ProviderWire> SeamProxy<I, W> {
    fn call<R: DeserializeOwned + Send + 'static>(
        &self,
        op: &'static str,
        args: serde_json::Result<JsonRpcValue>,
    ) -> BoxFuture<'static, Result<R>> {
        crate::backend_thunk::call_backend(&self.invoke, self.domain, &self.name, op, args)
    }
}

#[cfg(feature = "in-process")]
impl<I: ProviderWire, W: ProviderWire> ProviderSeam for SeamProxy<I, W> {
    type Item = I;
    type Write = W;

    fn provider(&self) -> &str {
        &self.name
    }

    fn list(&self) -> BoxFuture<'_, Result<Vec<I>>> {
        self.call(LIST_OP, Ok(serde_json::json!({})))
    }

    fn upsert<'a>(&'a self, write: &'a W) -> BoxFuture<'a, Result<()>> {
        self.call(UPSERT_OP, serde_json::to_value(write))
    }

    fn remove<'a>(&'a self, name: &'a str) -> BoxFuture<'a, Result<()>> {
        self.call(
            REMOVE_OP,
            serde_json::to_value(RemoveArgs {
                name: name.to_owned(),
            }),
        )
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
        dispatch_op(&seam, UPSERT_OP, network).await.unwrap();
        let listed = dispatch_op(&seam, LIST_OP, serde_json::json!({}))
            .await
            .unwrap();
        assert_eq!(
            serde_json::from_value::<Vec<NetworkSegment>>(listed).unwrap(),
            vec![iot()]
        );
        dispatch_op(&seam, REMOVE_OP, serde_json::json!({ "name": "iot" }))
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
        let registry: ProviderRegistry<
            dyn ProviderSeam<Item = NetworkSegment, Write = NetworkSegment>,
        > = ProviderRegistry::empty();
        registry
            .register_from_def(NETWORK_DOMAIN, "plugin-router", "router".into(), invoke)
            .unwrap();
        let proxy = registry.providers().remove(0);
        proxy.upsert(&iot()).await.unwrap();
        assert_eq!(proxy.list().await.unwrap(), vec![iot()]);
        proxy.remove("iot").await.unwrap();
        assert!(plugin.held().is_empty());
    }
}
