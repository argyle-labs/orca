use std::sync::Arc;

use anyhow::Result;
use utils::json::JsonRpcValue;
use utils::op_wire::{OpReply, decode_args, op_error, reply};

use crate::BoxFuture;
use crate::provider_registry::{NamedProvider, ProviderRegistry};
use crate::route::Route;

pub const DOMAIN: &str = "cert";

#[orca_macros::object(
    eq,
    default,
    verbatim,
    description = "A TLS certificate a provider holds."
)]
pub struct Certificate {
    pub names: Vec<String>,
    pub issuer: String,
    #[orca(description = "RFC 3339 UTC.")]
    pub not_after: String,
}

#[orca_macros::object(
    eq,
    default,
    verbatim,
    description = "The names a certificate must cover; the provider picks how to prove control."
)]
pub struct CertRequest {
    pub names: Vec<String>,
}

impl CertRequest {
    #[must_use]
    pub fn for_route(route: &Route) -> Self {
        Self {
            names: vec![route.value.clone()],
        }
    }
}

#[orca_macros::seam(
    description = "Lists, issues, and renews TLS certificates.",
    domain = DOMAIN,
    register = register_provider,
    deregister = deregister_provider,
    software,
)]
pub trait CertProvider: Send + Sync {
    fn name(&self) -> &str;

    fn certs(&self) -> BoxFuture<'_, Result<Vec<Certificate>>>;

    fn issue(&self, request: CertRequest) -> BoxFuture<'_, Result<Certificate>>;

    fn renew(&self, request: CertRequest) -> BoxFuture<'_, Result<Certificate>>;
}

pub static PROVIDERS: ProviderRegistry<dyn CertProvider> = ProviderRegistry::empty();

impl NamedProvider for dyn CertProvider {
    fn provider_name(&self) -> &str {
        self.name()
    }
}

pub fn provider_named(name: &str) -> Result<Arc<dyn CertProvider>> {
    PROVIDERS
        .providers()
        .into_iter()
        .find(|p| p.name() == name)
        .ok_or_else(|| anyhow::anyhow!("no cert provider named '{name}'"))
}

pub async fn dispatch_op(provider: &dyn CertProvider, op: &str, args: JsonRpcValue) -> OpReply {
    match op {
        CertProviderSeam::CERTS => reply(provider.certs().await),
        CertProviderSeam::ISSUE => reply(provider.issue(decode_args(op, args)?).await),
        CertProviderSeam::RENEW => reply(provider.renew(decode_args(op, args)?).await),
        other => Err(op_error(format!("unknown cert op: {other}"))),
    }
}

#[cfg(feature = "in-process")]
fn register_provider(
    owner: &str,
    provider: Arc<dyn CertProvider>,
) -> Result<(), crate::provider_registry::ProviderRegistryError> {
    PROVIDERS.register(owner, provider)
}

#[cfg(feature = "in-process")]
fn deregister_provider(name: &str) -> bool {
    PROVIDERS.deregister(name)
}
