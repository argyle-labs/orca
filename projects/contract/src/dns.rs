use std::sync::Arc;

use anyhow::Result;
use utils::json::JsonRpcValue;
use utils::op_wire::{OpReply, decode_args, op_error, reply};

use crate::BoxFuture;
use crate::provider_registry::{NamedProvider, ProviderRegistry};
use crate::route::{RealizeTarget, Route, RouteError, RouteRealizer};

pub const DOMAIN: &str = "dns";

#[orca_macros::object(
    args,
    copy,
    eq,
    default,
    rename_all = "kebab-case",
    description = "DNS resource record type."
)]
pub enum DnsRecordType {
    A,
    Aaaa,
    Cname,
    Txt,
    Mx,
    Srv,
    #[default]
    #[orca(other)]
    Unknown,
}

#[orca_macros::object(eq, default, verbatim, description = "One DNS resource record.")]
pub struct DnsRecord {
    pub name: String,
    pub record_type: DnsRecordType,
    pub value: String,
    #[orca(optional)]
    pub ttl: Option<u32>,
}

#[orca_macros::object(
    eq,
    default,
    verbatim,
    description = "A resolver-side override: queries for `domain` answer `answer` (an IP or a name)."
)]
pub struct DnsRewrite {
    pub domain: String,
    pub answer: String,
}

#[orca_macros::object(
    eq,
    default,
    verbatim,
    description = "Where the resolver forwards queries."
)]
pub struct DnsUpstreams {
    pub servers: Vec<String>,
    #[orca(
        default,
        description = "Plain resolvers used to look up encrypted upstream hostnames."
    )]
    pub bootstrap: Vec<String>,
}

#[orca_macros::seam(
    description = "Manages DNS records, rewrites, and upstream resolvers.",
    domain = DOMAIN,
    register = register_provider,
    deregister = deregister_provider,
    software,
)]
pub trait DnsProvider: Send + Sync {
    fn name(&self) -> &str;

    fn records(&self) -> BoxFuture<'_, Result<Vec<DnsRecord>>>;

    fn record_put(&self, record: DnsRecord) -> BoxFuture<'_, Result<()>>;

    fn record_delete(&self, record: DnsRecord) -> BoxFuture<'_, Result<()>>;

    fn rewrites(&self) -> BoxFuture<'_, Result<Vec<DnsRewrite>>>;

    fn rewrite_put(&self, rewrite: DnsRewrite) -> BoxFuture<'_, Result<()>>;

    fn rewrite_delete(&self, rewrite: DnsRewrite) -> BoxFuture<'_, Result<()>>;

    fn upstreams(&self) -> BoxFuture<'_, Result<DnsUpstreams>>;

    fn upstreams_set(&self, upstreams: DnsUpstreams) -> BoxFuture<'_, Result<()>>;
}

pub static PROVIDERS: ProviderRegistry<dyn DnsProvider> = ProviderRegistry::empty();

impl NamedProvider for dyn DnsProvider {
    fn provider_name(&self) -> &str {
        self.name()
    }
}

pub fn provider_named(name: &str) -> Result<Arc<dyn DnsProvider>> {
    PROVIDERS
        .providers()
        .into_iter()
        .find(|p| p.name() == name)
        .ok_or_else(|| anyhow::anyhow!("no dns provider named '{name}'"))
}

pub async fn dispatch_op(provider: &dyn DnsProvider, op: &str, args: JsonRpcValue) -> OpReply {
    match op {
        DnsProviderSeam::RECORDS => reply(provider.records().await),
        DnsProviderSeam::RECORD_PUT => reply(provider.record_put(decode_args(op, args)?).await),
        DnsProviderSeam::RECORD_DELETE => {
            reply(provider.record_delete(decode_args(op, args)?).await)
        }
        DnsProviderSeam::REWRITES => reply(provider.rewrites().await),
        DnsProviderSeam::REWRITE_PUT => reply(provider.rewrite_put(decode_args(op, args)?).await),
        DnsProviderSeam::REWRITE_DELETE => {
            reply(provider.rewrite_delete(decode_args(op, args)?).await)
        }
        DnsProviderSeam::UPSTREAMS => reply(provider.upstreams().await),
        DnsProviderSeam::UPSTREAMS_SET => {
            reply(provider.upstreams_set(decode_args(op, args)?).await)
        }
        other => Err(op_error(format!("unknown dns op: {other}"))),
    }
}

#[derive(Debug)]
pub struct DnsRoutes<P>(pub P);

impl<P: DnsProvider> RouteRealizer for DnsRoutes<P> {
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
            Ok(self
                .0
                .rewrite_put(DnsRewrite {
                    domain: route.value.clone(),
                    answer: target.host.clone(),
                })
                .await?)
        })
    }

    fn withdraw<'a>(&'a self, route: &'a Route) -> BoxFuture<'a, Result<(), RouteError>> {
        Box::pin(async move {
            let held = self.0.rewrites().await?;
            for rewrite in held.into_iter().filter(|r| r.domain == route.value) {
                self.0.rewrite_delete(rewrite).await?;
            }
            Ok(())
        })
    }
}

#[cfg(feature = "in-process")]
fn register_provider(
    owner: &str,
    provider: Arc<dyn DnsProvider>,
) -> Result<(), crate::provider_registry::ProviderRegistryError> {
    PROVIDERS.register(owner, provider)
}

#[cfg(feature = "in-process")]
fn deregister_provider(name: &str) -> bool {
    PROVIDERS.deregister(name)
}
