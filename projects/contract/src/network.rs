use std::sync::{Arc, PoisonError, RwLock};

use anyhow::Result;
use serde::Serialize;
use serde::de::DeserializeOwned;
use utils::json::JsonRpcValue;
use utils::op_wire::{decode_args, encode_reply, op_error, op_failed};

use crate::BoxFuture;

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

#[derive::orca_struct(
    eq,
    description = "A network: its VLAN, its subnet and the Wi-Fi broadcast onto it."
)]
pub struct NetworkSegment {
    #[orca(description = "The network's name; rules address it by this name.")]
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
    Device,
    Internet,
    #[default]
    #[orca(other)]
    Unknown,
}

#[derive::orca_struct(
    eq,
    default,
    description = "One side of a rule, by name: a workload, a network, a device, or the internet."
)]
pub struct TrafficRulePeer {
    pub kind: PeerKind,
    #[orca(
        optional,
        description = "The name of the workload, network or device; unset for the internet."
    )]
    pub name: Option<String>,
}

#[derive::orca_struct(
    eq,
    default,
    description = "A firewall or NAT rule between two named peers."
)]
pub struct TrafficRule {
    #[orca(description = "The rule's name.")]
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

pub struct ProviderRegistry<I, W>(RwLock<Vec<SharedSeam<I, W>>>);

pub static NETWORKS: ProviderRegistry<NetworkSegment, NetworkSegment> = ProviderRegistry::empty();
pub static RULES: ProviderRegistry<TrafficRule, ResolvedTrafficRule> = ProviderRegistry::empty();

impl<I: ProviderWire, W: ProviderWire> ProviderRegistry<I, W> {
    #[must_use]
    pub const fn empty() -> Self {
        Self(RwLock::new(Vec::new()))
    }

    pub fn register(&self, seam: SharedSeam<I, W>) {
        let mut g = self.0.write().unwrap_or_else(PoisonError::into_inner);
        let name = seam.provider().to_owned();
        if let Some(slot) = g.iter_mut().find(|s| s.provider() == name) {
            *slot = seam;
        } else {
            g.push(seam);
        }
    }

    pub fn providers(&self) -> Vec<SharedSeam<I, W>> {
        self.0
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    pub fn deregister(&self, name: &str) -> bool {
        let mut g = self.0.write().unwrap_or_else(PoisonError::into_inner);
        let before = g.len();
        g.retain(|s| s.provider() != name);
        before != g.len()
    }

    #[cfg(feature = "in-process")]
    pub fn register_from_def(
        &self,
        domain: &'static str,
        name: String,
        invoke: crate::backend_thunk::InvokeThunk,
    ) {
        self.register(Arc::new(SeamProxy::<I, W> {
            domain,
            name,
            invoke,
            wire: std::marker::PhantomData,
        }));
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
struct SeamProxy<I, W> {
    domain: &'static str,
    name: String,
    invoke: crate::backend_thunk::InvokeThunk,
    wire: std::marker::PhantomData<fn() -> (I, W)>,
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
    use std::sync::Mutex;

    use super::*;

    #[derive(Default)]
    struct FakeNetworks {
        name: &'static str,
        held: Mutex<Vec<NetworkSegment>>,
    }

    impl ProviderSeam for FakeNetworks {
        type Item = NetworkSegment;
        type Write = NetworkSegment;

        fn provider(&self) -> &str {
            self.name
        }

        fn list(&self) -> BoxFuture<'_, Result<Vec<NetworkSegment>>> {
            let held = self.held();
            Box::pin(async move { Ok(held) })
        }

        fn upsert<'a>(&'a self, write: &'a NetworkSegment) -> BoxFuture<'a, Result<()>> {
            if let Ok(mut held) = self.held.lock() {
                held.retain(|n| n.name != write.name);
                held.push(write.clone());
            }
            Box::pin(async { Ok(()) })
        }

        fn remove<'a>(&'a self, name: &'a str) -> BoxFuture<'a, Result<()>> {
            if let Ok(mut held) = self.held.lock() {
                held.retain(|n| n.name != name);
            }
            Box::pin(async { Ok(()) })
        }
    }

    impl FakeNetworks {
        fn held(&self) -> Vec<NetworkSegment> {
            self.held.lock().map(|h| h.clone()).unwrap_or_default()
        }
    }

    fn iot() -> NetworkSegment {
        NetworkSegment {
            name: "iot".into(),
            vlan: Some(20),
            subnet: Some("10.0.20.0/24".into()),
            wifi: Some(WifiBroadcast {
                ssid: "things".into(),
            }),
        }
    }

    #[test]
    fn registering_a_provider_twice_replaces_it() {
        let registry: ProviderRegistry<NetworkSegment, NetworkSegment> = ProviderRegistry::empty();
        registry.register(Arc::new(FakeNetworks {
            name: "router",
            ..FakeNetworks::default()
        }));
        registry.register(Arc::new(FakeNetworks {
            name: "router",
            ..FakeNetworks::default()
        }));
        assert_eq!(registry.providers().len(), 1);
        assert!(registry.deregister("router"));
        assert!(registry.providers().is_empty());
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
        let registry: ProviderRegistry<NetworkSegment, NetworkSegment> = ProviderRegistry::empty();
        registry.register_from_def(NETWORK_DOMAIN, "router".into(), invoke);
        let proxy = registry.providers().remove(0);
        proxy.upsert(&iot()).await.unwrap();
        assert_eq!(proxy.list().await.unwrap(), vec![iot()]);
        proxy.remove("iot").await.unwrap();
        assert!(plugin.held().is_empty());
    }
}
