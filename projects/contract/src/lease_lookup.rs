use std::sync::Arc;
use utils::json::JsonRpcValue;
use utils::op_wire::{decode_args, encode_reply, op_error, op_failed};

use anyhow::Result;

use crate::BoxFuture;

#[derive::orca_struct(
    eq,
    default,
    description = "Find the address leases or reservations held for one system. A lease matches when its hostname or IPv4 address is in the query."
)]
pub struct LeaseQuery {
    #[orca(
        default,
        description = "Hostnames to match, compared case-insensitively."
    )]
    pub hostnames: Vec<String>,
    #[orca(default, description = "IPv4 addresses to match.")]
    pub ipv4: Vec<String>,
}

#[derive::orca_struct(
    eq,
    description = "One DHCP lease or static reservation a network provider holds."
)]
pub struct AddressLease {
    #[orca(description = "MAC address, lowercase and colon-separated.")]
    pub mac: String,
    #[orca(optional)]
    pub hostname: Option<String>,
    #[orca(optional)]
    pub ipv4: Option<String>,
    #[orca(
        default,
        description = "A static reservation rather than a dynamic lease."
    )]
    pub reserved: bool,
}

pub trait LeaseProvider: Send + Sync {
    fn name(&self) -> &str;

    fn lookup(&self, query: LeaseQuery) -> BoxFuture<'_, Result<Vec<AddressLease>>>;
}

impl crate::host_registry::Named for dyn LeaseProvider {
    fn host_name(&self) -> &str {
        self.name()
    }
}

static GLOBAL: crate::host_registry::HostRegistry<dyn LeaseProvider> =
    crate::host_registry::HostRegistry::new(
        "lease provider",
        "no lease provider registered; install a router or DHCP plugin",
    );

pub fn register_provider(provider: Arc<dyn LeaseProvider>) {
    GLOBAL.register(provider);
}

pub fn providers() -> Vec<Arc<dyn LeaseProvider>> {
    GLOBAL.all()
}

pub fn deregister_provider(name: &str) -> bool {
    GLOBAL.deregister(name)
}

#[derive::orca_struct(eq, description = "What one lease provider answered for a query.")]
pub struct LeaseAnswer {
    pub provider: String,
    #[orca(default)]
    pub leases: Vec<AddressLease>,
    #[orca(optional)]
    pub error: Option<String>,
}

pub async fn lookup(query: &LeaseQuery) -> Vec<LeaseAnswer> {
    let mut out = Vec::new();
    for p in providers() {
        let (leases, error) = match p.lookup(query.clone()).await {
            Ok(leases) => (leases, None),
            Err(e) => (Vec::new(), Some(format!("{e:#}"))),
        };
        out.push(LeaseAnswer {
            provider: p.name().to_owned(),
            leases,
            error,
        });
    }
    out
}

pub const LOOKUP_OP: &str = "lookup";

pub async fn dispatch_op(
    provider: &dyn LeaseProvider,
    op: &str,
    args: JsonRpcValue,
) -> std::result::Result<JsonRpcValue, JsonRpcValue> {
    match op {
        LOOKUP_OP => encode_reply(
            &provider
                .lookup(decode_args(op, args)?)
                .await
                .map_err(op_failed)?,
        ),
        other => Err(op_error(format!("unknown lease_lookup op: {other}"))),
    }
}

#[cfg(feature = "in-process")]
pub fn register_from_def(name: String, invoke: crate::backend_thunk::InvokeThunk) -> Result<()> {
    register_provider(Arc::new(LeaseProxy { name, invoke }));
    Ok(())
}

#[cfg(feature = "in-process")]
struct LeaseProxy {
    name: String,
    invoke: crate::backend_thunk::InvokeThunk,
}

#[cfg(feature = "in-process")]
impl LeaseProvider for LeaseProxy {
    fn name(&self) -> &str {
        &self.name
    }

    fn lookup(&self, query: LeaseQuery) -> BoxFuture<'_, Result<Vec<AddressLease>>> {
        crate::backend_thunk::call_backend(
            &self.invoke,
            "lease_lookup",
            &self.name,
            LOOKUP_OP,
            serde_json::to_value(&query),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fixed(&'static str);

    impl LeaseProvider for Fixed {
        fn name(&self) -> &str {
            self.0
        }

        fn lookup(&self, query: LeaseQuery) -> BoxFuture<'_, Result<Vec<AddressLease>>> {
            Box::pin(async move {
                Ok(query
                    .hostnames
                    .into_iter()
                    .map(|h| AddressLease {
                        mac: "02:00:00:00:00:01".into(),
                        hostname: Some(h),
                        ipv4: None,
                        reserved: true,
                    })
                    .collect())
            })
        }
    }

    #[tokio::test]
    async fn lookup_round_trips_the_wire() {
        let out = dispatch_op(
            &Fixed("lease-wire"),
            LOOKUP_OP,
            serde_json::json!({ "hostnames": ["host-a"] }),
        )
        .await
        .unwrap();
        let leases: Vec<AddressLease> = serde_json::from_value(out).unwrap();
        assert_eq!(leases[0].hostname.as_deref(), Some("host-a"));
        assert!(
            dispatch_op(&Fixed("lease-wire"), "nope", serde_json::json!({}))
                .await
                .is_err()
        );
    }

    #[cfg(feature = "in-process")]
    #[tokio::test]
    async fn the_proxy_round_trips_through_dispatch_op() {
        let backend: Arc<dyn LeaseProvider> = Arc::new(Fixed("lease-backend"));
        let proxy = LeaseProxy {
            name: "lease-proxy".into(),
            invoke: Arc::new(move |op: &str, args, _call| {
                tokio::runtime::Handle::current().block_on(dispatch_op(backend.as_ref(), op, args))
            }),
        };
        let leases = proxy
            .lookup(LeaseQuery {
                hostnames: vec!["host-a".into()],
                ipv4: Vec::new(),
            })
            .await
            .unwrap();
        assert_eq!(leases[0].hostname.as_deref(), Some("host-a"));
        assert_eq!(leases[0].mac, "02:00:00:00:00:01");
    }
}
