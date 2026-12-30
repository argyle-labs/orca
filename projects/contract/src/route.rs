use std::collections::BTreeMap;
use std::sync::Arc;

use thiserror::Error;
use utils::json::JsonRpcValue;
use utils::op_wire::{decode_args, encode_reply, op_error, op_failed};

use crate::provider_registry::{NamedProvider, ProviderRegistry};

pub use utils::BoxFuture;
pub use utils::route::{Route, Routes};

#[derive::orca_struct(
    eq,
    default,
    verbatim,
    description = "What a route is realized *toward* — the concrete destination a realizer points the name/address at. Kept small and generic; each realizer reads only the fields its facet needs (a DNS realizer uses `host`; a reverse proxy uses `host`+`port`+`scheme`)."
)]
pub struct RealizeTarget {
    #[orca(
        description = "Destination host/IP the name or route resolves/forwards to (the A-record value a DNS realizer writes, the upstream a reverse proxy forwards to)."
    )]
    pub host: String,
    #[orca(
        optional,
        description = "Destination port, when relevant (a reverse-proxy upstream). `None` = the realizer's own default."
    )]
    pub port: Option<u16>,
    #[orca(
        optional,
        description = "Upstream scheme for a reverse proxy (`http`/`https`). `None` = realizer default. Irrelevant to pure-DNS realizers."
    )]
    pub scheme: Option<String>,
}

#[derive::orca_struct(
    eq,
    verbatim,
    description = "One realizer's result within a [`register`]/[`withdraw`] fan-out. A single provider's failure is reported here, not fatal to the pass (contrast [`RouteError::Unavailable`], which is a whole-call refusal)."
)]
pub struct RealizeOutcome {
    pub provider: String,
    pub ok: bool,
    #[orca(default, skip_if = "String::is_empty")]
    pub detail: String,
}

#[derive::orca_struct(
    eq,
    default,
    verbatim,
    description = "The route kinds realizable *right now*, each mapped to the providers backing it — derived live from the registry. A caller reads this to know which registration capabilities are active before calling [`register`]. An empty `kinds` map means nothing can be realized (no realizer is registered)."
)]
pub struct RouteCapabilities {
    #[orca(
        description = "`kind` (`\"fqdn\"`, `\"lan_v4\"`, …) → sorted provider names that realize it."
    )]
    pub kinds: BTreeMap<String, Vec<String>>,
}

impl RouteCapabilities {
    #[must_use]
    pub fn supports(&self, kind: &str) -> bool {
        self.kinds.contains_key(kind)
    }
}

#[derive(Debug, Error)]
pub enum RouteError {
    #[error("no provider offers the `{0}` route-registration capability")]
    Unavailable(String),
    #[error("transport error: {0}")]
    Transport(String),
    #[error("{0}")]
    Other(String),
}

pub trait RouteRealizer: Send + Sync {
    fn provider(&self) -> &str;

    fn kinds(&self) -> Vec<String>;

    fn handles(&self, route: &Route) -> bool {
        self.kinds().iter().any(|k| k == &route.kind)
    }

    fn realize<'a>(
        &'a self,
        route: &'a Route,
        target: &'a RealizeTarget,
    ) -> BoxFuture<'a, Result<(), RouteError>>;

    fn withdraw<'a>(&'a self, route: &'a Route) -> BoxFuture<'a, Result<(), RouteError>>;
}

pub static REALIZERS: ProviderRegistry<dyn RouteRealizer> = ProviderRegistry::empty();

impl NamedProvider for dyn RouteRealizer {
    fn provider_name(&self) -> &str {
        self.provider()
    }
}

#[must_use]
pub fn capabilities() -> RouteCapabilities {
    let mut kinds: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for r in REALIZERS.providers() {
        for k in r.kinds() {
            kinds.entry(k).or_default().push(r.provider().to_owned());
        }
    }
    for providers in kinds.values_mut() {
        providers.sort();
        providers.dedup();
    }
    RouteCapabilities { kinds }
}

pub async fn register(
    route: &Route,
    target: &RealizeTarget,
) -> Result<Vec<RealizeOutcome>, RouteError> {
    let mut out = Vec::new();
    for r in realizers_handling(route)? {
        out.push(outcome_of(r.as_ref(), r.realize(route, target).await));
    }
    Ok(out)
}

pub async fn withdraw(route: &Route) -> Result<Vec<RealizeOutcome>, RouteError> {
    let mut out = Vec::new();
    for r in realizers_handling(route)? {
        out.push(outcome_of(r.as_ref(), r.withdraw(route).await));
    }
    Ok(out)
}

fn realizers_handling(route: &Route) -> Result<Vec<Arc<dyn RouteRealizer>>, RouteError> {
    let chosen: Vec<Arc<dyn RouteRealizer>> = REALIZERS
        .providers()
        .into_iter()
        .filter(|r| r.handles(route))
        .collect();
    if chosen.is_empty() {
        return Err(RouteError::Unavailable(route.kind.clone()));
    }
    Ok(chosen)
}

fn outcome_of<E: std::fmt::Display>(
    realizer: &dyn RouteRealizer,
    result: Result<(), E>,
) -> RealizeOutcome {
    RealizeOutcome {
        provider: realizer.provider().to_owned(),
        ok: result.is_ok(),
        detail: result.err().map(|e| e.to_string()).unwrap_or_default(),
    }
}

pub const DOMAIN: &str = "route";
pub const REALIZE_OP: &str = "realize";
pub const WITHDRAW_OP: &str = "withdraw";

#[derive::orca_struct(
    verbatim,
    description = "The arguments of a realize call: the route and where it points."
)]
pub struct RealizeArgs {
    pub route: Route,
    pub target: RealizeTarget,
}

pub async fn dispatch_op(
    realizer: &dyn RouteRealizer,
    op: &str,
    args: JsonRpcValue,
) -> Result<JsonRpcValue, JsonRpcValue> {
    match op {
        REALIZE_OP => {
            let RealizeArgs { route, target } = decode_args(op, args)?;
            realizer.realize(&route, &target).await.map_err(op_failed)?;
            encode_reply(&())
        }
        WITHDRAW_OP => {
            let route: Route = decode_args(op, args)?;
            realizer.withdraw(&route).await.map_err(op_failed)?;
            encode_reply(&())
        }
        other => Err(op_error(format!("unknown route op: {other}"))),
    }
}

#[cfg(feature = "in-process")]
pub fn register_from_def(
    owner: &str,
    name: String,
    kinds: Vec<String>,
    invoke: crate::backend_thunk::InvokeThunk,
) -> Result<(), crate::provider_registry::ProviderRegistryError> {
    REALIZERS.register(
        owner,
        Arc::new(RealizerProxy {
            name,
            kinds,
            invoke,
        }),
    )
}

#[cfg(feature = "in-process")]
crate::seam::inventory::submit! {
    crate::seam::SeamDomain::bound(
        DOMAIN,
        |binding: crate::seam::SeamBinding<'_>| {
            Ok(register_from_def(
                binding.software,
                binding.def.name.clone(),
                binding.def.capabilities.clone(),
                binding.invoke,
            )?)
        },
        |name: &str| REALIZERS.deregister(name),
    )
}

#[cfg(feature = "in-process")]
struct RealizerProxy {
    name: String,
    kinds: Vec<String>,
    invoke: crate::backend_thunk::InvokeThunk,
}

#[cfg(feature = "in-process")]
impl RealizerProxy {
    fn call(
        &self,
        op: &'static str,
        args: serde_json::Result<JsonRpcValue>,
    ) -> BoxFuture<'static, Result<(), RouteError>> {
        let reply = crate::seam::call_backend::<(), _, crate::seam::SeamCallError>(
            &self.invoke,
            DOMAIN,
            &self.name,
            op,
            args,
            crate::seam::WireHooks::NONE,
        );
        Box::pin(async move {
            reply
                .await
                .map_err(|e| RouteError::Transport(e.to_string()))
        })
    }
}

#[cfg(feature = "in-process")]
impl RouteRealizer for RealizerProxy {
    fn provider(&self) -> &str {
        &self.name
    }

    fn kinds(&self) -> Vec<String> {
        self.kinds.clone()
    }

    fn realize<'a>(
        &'a self,
        route: &'a Route,
        target: &'a RealizeTarget,
    ) -> BoxFuture<'a, Result<(), RouteError>> {
        self.call(
            REALIZE_OP,
            serde_json::to_value(RealizeArgs {
                route: route.clone(),
                target: target.clone(),
            }),
        )
    }

    fn withdraw<'a>(&'a self, route: &'a Route) -> BoxFuture<'a, Result<(), RouteError>> {
        self.call(WITHDRAW_OP, serde_json::to_value(route))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::sync::Mutex;

    static LOCK: Mutex<()> = Mutex::const_new(());

    async fn isolate() -> tokio::sync::MutexGuard<'static, ()> {
        let g = LOCK.lock().await;
        for r in REALIZERS.providers() {
            REALIZERS.deregister(r.provider());
        }
        g
    }

    struct MockRealizer {
        name: &'static str,
        kinds: Vec<String>,
        fail: bool,
    }

    impl MockRealizer {
        fn arc(name: &'static str, kinds: &[&str], fail: bool) -> Arc<dyn RouteRealizer> {
            Arc::new(Self {
                name,
                kinds: kinds.iter().map(ToString::to_string).collect(),
                fail,
            })
        }
    }

    impl RouteRealizer for MockRealizer {
        fn provider(&self) -> &str {
            self.name
        }
        fn kinds(&self) -> Vec<String> {
            self.kinds.clone()
        }
        fn realize<'a>(
            &'a self,
            _route: &'a Route,
            _target: &'a RealizeTarget,
        ) -> BoxFuture<'a, Result<(), RouteError>> {
            let fail = self.fail;
            Box::pin(async move {
                if fail {
                    Err(RouteError::Other("boom".into()))
                } else {
                    Ok(())
                }
            })
        }
        fn withdraw<'a>(&'a self, _route: &'a Route) -> BoxFuture<'a, Result<(), RouteError>> {
            Box::pin(async move { Ok(()) })
        }
    }

    fn fqdn(host: &str) -> Route {
        Route::new("fqdn", "https", host, None)
    }

    #[tokio::test]
    async fn register_fans_out_to_every_handler() {
        let _g = isolate().await;
        REALIZERS
            .register(
                "route-tests",
                MockRealizer::arc("caddy-a", &["fqdn"], false),
            )
            .unwrap();
        REALIZERS
            .register(
                "route-tests",
                MockRealizer::arc("adguard-a", &["fqdn"], false),
            )
            .unwrap();
        let out = register(&fqdn("x.example.com"), &RealizeTarget::default())
            .await
            .expect("has handlers");
        let mut names: Vec<_> = out.iter().map(|o| o.provider.clone()).collect();
        names.sort();
        assert!(names.contains(&"caddy-a".to_owned()));
        assert!(names.contains(&"adguard-a".to_owned()));
        assert!(out.iter().all(|o| o.ok));
        REALIZERS.deregister("caddy-a");
        REALIZERS.deregister("adguard-a");
    }

    #[tokio::test]
    async fn unavailable_capability_is_a_refusal_not_a_silent_success() {
        let _g = isolate().await;
        REALIZERS
            .register(
                "route-tests",
                MockRealizer::arc("caddy-b", &["fqdn"], false),
            )
            .unwrap();
        let err = register(
            &Route::new("lan_v4", "http", "10.0.0.5", Some(80)),
            &RealizeTarget::default(),
        )
        .await
        .expect_err("no lan_v4 realizer");
        assert!(matches!(err, RouteError::Unavailable(k) if k == "lan_v4"));
        REALIZERS.deregister("caddy-b");
    }

    #[tokio::test]
    async fn one_provider_failure_is_reported_not_fatal() {
        let _g = isolate().await;
        REALIZERS
            .register(
                "route-tests",
                MockRealizer::arc("caddy-c", &["fqdn"], false),
            )
            .unwrap();
        REALIZERS
            .register(
                "route-tests",
                MockRealizer::arc("adguard-c", &["fqdn"], true),
            )
            .unwrap();
        let out = register(&fqdn("y.example.com"), &RealizeTarget::default())
            .await
            .expect("has handlers");
        let ok: Vec<_> = out.iter().filter(|o| o.ok).map(|o| &o.provider).collect();
        let bad: Vec<_> = out.iter().filter(|o| !o.ok).map(|o| &o.provider).collect();
        assert_eq!(ok, vec![&"caddy-c".to_owned()]);
        assert_eq!(bad, vec![&"adguard-c".to_owned()]);
        assert!(out.iter().find(|o| !o.ok).unwrap().detail.contains("boom"));
        REALIZERS.deregister("caddy-c");
        REALIZERS.deregister("adguard-c");
    }

    #[tokio::test]
    async fn capabilities_report_active_kinds_and_providers() {
        let _g = isolate().await;
        REALIZERS
            .register(
                "route-tests",
                MockRealizer::arc("caddy-d", &["fqdn"], false),
            )
            .unwrap();
        REALIZERS
            .register(
                "route-tests",
                MockRealizer::arc("opnsense-d", &["fqdn", "lan_v4"], false),
            )
            .unwrap();
        let caps = capabilities();
        assert!(caps.supports("fqdn"));
        assert!(caps.supports("lan_v4"));
        assert!(caps.kinds["fqdn"].contains(&"caddy-d".to_owned()));
        assert!(caps.kinds["fqdn"].contains(&"opnsense-d".to_owned()));
        assert_eq!(&caps.kinds["lan_v4"], &vec!["opnsense-d".to_owned()]);
        REALIZERS.deregister("caddy-d");
        REALIZERS.deregister("opnsense-d");
    }
}
