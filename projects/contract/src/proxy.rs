use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, LazyLock, Mutex};

use anyhow::{Result, anyhow, bail};
use utils::json::JsonRpcValue;
use utils::op_wire::{OpReply, decode_args, op_error, reply};

use crate::BoxFuture;
use crate::provider_registry::{NamedProvider, ProviderRegistry};
use crate::route::{RealizeTarget, Route, RouteError, RouteRealizer};

pub const DOMAIN: &str = "proxy";

#[orca_macros::object(
    args,
    copy,
    eq,
    default,
    rename_all = "kebab-case",
    description = "How the proxy terminates TLS for a route."
)]
pub enum ProxyTls {
    #[default]
    Automatic,
    Internal,
    Off,
}

#[orca_macros::object(
    eq,
    verbatim,
    description = "One reverse-proxy route: requests for `route` forward to `upstream`."
)]
pub struct ProxyRoute {
    pub route: Route,
    pub upstream: RealizeTarget,
    #[orca(default)]
    pub tls: ProxyTls,
}

#[orca_macros::object(eq, default, verbatim, description = "A proxy's whole route table.")]
pub struct ProxyConfig {
    pub routes: Vec<ProxyRoute>,
}

#[orca_macros::seam(
    description = "Reads, validates, and writes a reverse proxy's whole config; core makes every write safe.",
    domain = DOMAIN,
    register = register_backend,
    deregister = deregister_backend,
    software,
)]
pub trait ProxyBackend: Send + Sync {
    fn name(&self) -> &str;

    fn config(&self) -> BoxFuture<'_, Result<ProxyConfig>>;

    fn config_put(&self, config: ProxyConfig) -> BoxFuture<'_, Result<()>>;

    fn validate(&self, config: ProxyConfig) -> BoxFuture<'_, Result<()>>;
}

pub static BACKENDS: ProviderRegistry<dyn ProxyBackend> = ProviderRegistry::empty();

impl NamedProvider for dyn ProxyBackend {
    fn provider_name(&self) -> &str {
        self.name()
    }
}

static WRITING: LazyLock<Mutex<BTreeSet<String>>> = LazyLock::new(Mutex::default);

static LAST_GOOD: LazyLock<Mutex<BTreeMap<String, ProxyConfig>>> = LazyLock::new(Mutex::default);

struct WriteSlot(String);

impl WriteSlot {
    fn claim(name: &str) -> Result<Self> {
        let claimed = WRITING
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(name.to_owned());
        if !claimed {
            bail!("proxy '{name}' already has a write in flight");
        }
        Ok(Self(name.to_owned()))
    }
}

impl Drop for WriteSlot {
    fn drop(&mut self) {
        WRITING
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&self.0);
    }
}

fn last_good_map() -> std::sync::MutexGuard<'static, BTreeMap<String, ProxyConfig>> {
    LAST_GOOD
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

#[must_use]
pub fn last_good(name: &str) -> Option<ProxyConfig> {
    last_good_map().get(name).cloned()
}

async fn write_or_revert(
    backend: &dyn ProxyBackend,
    current: &ProxyConfig,
    candidate: &ProxyConfig,
) -> Result<()> {
    let written = match backend.config_put(candidate.clone()).await {
        Ok(()) => backend.config().await,
        Err(e) => Err(e),
    };
    let failure = match written {
        Ok(live) if live == *candidate => return Ok(()),
        Ok(_) => anyhow!("live config does not match the write"),
        Err(e) => e,
    };
    match backend.config_put(current.clone()).await {
        Ok(()) => Err(failure.context("write failed; reverted to the previous config")),
        Err(revert) => Err(failure.context(format!("write failed and revert failed: {revert:#}"))),
    }
}

pub async fn apply(
    backend: &dyn ProxyBackend,
    change: impl FnOnce(&mut ProxyConfig),
) -> Result<ProxyConfig> {
    let _slot = WriteSlot::claim(backend.name())?;
    let current = backend.config().await?;
    let mut candidate = current.clone();
    change(&mut candidate);
    if candidate == current {
        return Ok(current);
    }
    backend
        .validate(candidate.clone())
        .await
        .map_err(|e| e.context("proxy rejected the config; nothing written"))?;
    write_or_revert(backend, &current, &candidate).await?;
    last_good_map().insert(backend.name().to_owned(), current);
    Ok(candidate)
}

pub async fn route_put(backend: &dyn ProxyBackend, route: ProxyRoute) -> Result<ProxyConfig> {
    apply(backend, |config| {
        config.routes.retain(|r| r.route.value != route.route.value);
        config.routes.push(route);
    })
    .await
}

pub async fn route_delete(backend: &dyn ProxyBackend, host: &str) -> Result<ProxyConfig> {
    apply(backend, |config| {
        config.routes.retain(|r| r.route.value != host);
    })
    .await
}

pub async fn revert(backend: &dyn ProxyBackend) -> Result<ProxyConfig> {
    let previous =
        last_good(backend.name()).ok_or_else(|| anyhow!("no last-good config recorded"))?;
    apply(backend, |config| *config = previous).await
}

pub fn backend_named(name: &str) -> Result<Arc<dyn ProxyBackend>> {
    BACKENDS
        .providers()
        .into_iter()
        .find(|p| p.name() == name)
        .ok_or_else(|| anyhow!("no proxy named '{name}'"))
}

pub async fn dispatch_op(backend: &dyn ProxyBackend, op: &str, args: JsonRpcValue) -> OpReply {
    match op {
        ProxyBackendSeam::CONFIG => reply(backend.config().await),
        ProxyBackendSeam::CONFIG_PUT => reply(backend.config_put(decode_args(op, args)?).await),
        ProxyBackendSeam::VALIDATE => reply(backend.validate(decode_args(op, args)?).await),
        other => Err(op_error(format!("unknown proxy op: {other}"))),
    }
}

#[derive(Debug)]
pub struct ProxyRoutes<B>(pub B);

impl<B: ProxyBackend> RouteRealizer for ProxyRoutes<B> {
    fn name(&self) -> &str {
        self.0.name()
    }

    fn kinds(&self) -> Vec<String> {
        vec!["fqdn".to_owned()]
    }

    fn realize<'a>(
        &'a self,
        route: &'a Route,
        target: &'a RealizeTarget,
    ) -> BoxFuture<'a, Result<(), RouteError>> {
        Box::pin(async move {
            let route = ProxyRoute {
                route: route.clone(),
                upstream: target.clone(),
                tls: ProxyTls::default(),
            };
            route_put(&self.0, route).await?;
            Ok(())
        })
    }

    fn withdraw<'a>(&'a self, route: &'a Route) -> BoxFuture<'a, Result<(), RouteError>> {
        Box::pin(async move {
            route_delete(&self.0, &route.value).await?;
            Ok(())
        })
    }
}

#[cfg(feature = "in-process")]
fn register_backend(
    owner: &str,
    backend: Arc<dyn ProxyBackend>,
) -> Result<(), crate::provider_registry::ProviderRegistryError> {
    BACKENDS.register(owner, backend)
}

#[cfg(feature = "in-process")]
fn deregister_backend(name: &str) -> bool {
    BACKENDS.deregister(name)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex as StdMutex;

    #[derive(Default)]
    struct FakeProxy {
        name: &'static str,
        live: StdMutex<ProxyConfig>,
        reject: bool,
        fail_put_with: Option<&'static str>,
    }

    impl ProxyBackend for FakeProxy {
        fn name(&self) -> &str {
            self.name
        }
        fn config(&self) -> BoxFuture<'_, Result<ProxyConfig>> {
            let live = self.live.lock().unwrap().clone();
            Box::pin(async move { Ok(live) })
        }
        fn config_put(&self, config: ProxyConfig) -> BoxFuture<'_, Result<()>> {
            Box::pin(async move {
                let bad = config
                    .routes
                    .iter()
                    .any(|r| Some(r.route.value.as_str()) == self.fail_put_with);
                *self.live.lock().unwrap() = config;
                if bad {
                    bail!("reload failed");
                }
                Ok(())
            })
        }
        fn validate(&self, _config: ProxyConfig) -> BoxFuture<'_, Result<()>> {
            let reject = self.reject;
            Box::pin(async move {
                if reject {
                    bail!("bad config");
                }
                Ok(())
            })
        }
    }

    fn route(host: &str) -> ProxyRoute {
        ProxyRoute {
            route: Route::new("fqdn", "https", host, None),
            upstream: RealizeTarget {
                host: "10.0.0.5".into(),
                port: Some(8080),
                scheme: None,
            },
            tls: ProxyTls::Automatic,
        }
    }

    fn hosts(config: &ProxyConfig) -> Vec<&str> {
        config
            .routes
            .iter()
            .map(|r| r.route.value.as_str())
            .collect()
    }

    #[tokio::test]
    async fn put_writes_and_records_last_good() {
        let proxy = FakeProxy {
            name: "px-ok",
            ..FakeProxy::default()
        };
        route_put(&proxy, route("a.example")).await.unwrap();
        route_put(&proxy, route("b.example")).await.unwrap();
        assert_eq!(
            hosts(&proxy.live.lock().unwrap()),
            ["a.example", "b.example"]
        );
        assert_eq!(hosts(&last_good("px-ok").unwrap()), ["a.example"]);
        revert(&proxy).await.unwrap();
        assert_eq!(hosts(&proxy.live.lock().unwrap()), ["a.example"]);
    }

    #[tokio::test]
    async fn rejected_config_is_never_written() {
        let proxy = FakeProxy {
            name: "px-reject",
            reject: true,
            ..FakeProxy::default()
        };
        let err = route_put(&proxy, route("a.example")).await.unwrap_err();
        assert!(format!("{err:#}").contains("nothing written"), "{err:#}");
        assert!(proxy.live.lock().unwrap().routes.is_empty());
    }

    #[tokio::test]
    async fn failed_write_reverts_to_previous_config() {
        let proxy = FakeProxy {
            name: "px-revert",
            fail_put_with: Some("bad.example"),
            ..FakeProxy::default()
        };
        route_put(&proxy, route("a.example")).await.unwrap();
        let err = route_put(&proxy, route("bad.example")).await.unwrap_err();
        assert!(format!("{err:#}").contains("reverted"), "{err:#}");
        assert_eq!(hosts(&proxy.live.lock().unwrap()), ["a.example"]);
    }

    #[tokio::test]
    async fn realizer_withdraw_removes_the_route() {
        let realizer = ProxyRoutes(FakeProxy {
            name: "px-route",
            ..FakeProxy::default()
        });
        let r = Route::new("fqdn", "https", "c.example", None);
        let target = RealizeTarget {
            host: "10.0.0.9".into(),
            ..RealizeTarget::default()
        };
        realizer.realize(&r, &target).await.unwrap();
        assert_eq!(hosts(&realizer.0.live.lock().unwrap()), ["c.example"]);
        realizer.withdraw(&r).await.unwrap();
        assert!(realizer.0.live.lock().unwrap().routes.is_empty());
    }
}
