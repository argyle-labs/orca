use std::sync::{Arc, LazyLock, PoisonError, RwLock};
use utils::json::JsonRpcValue;
use utils::op_wire::{decode_args, encode_reply, op_error, op_failed};

use anyhow::Result;

use crate::BoxFuture;

#[derive::orca_struct(
    default,
    verbatim,
    description = "Filter for a `list` fan-out. `None` = every tunnel."
)]
pub struct TunnelQuery {
    #[orca(optional, description = "Restrict to a single tunnel id.")]
    pub id: Option<String>,
}

#[derive::orca_struct(verbatim, description = "Live state of one peer on a tunnel.")]
pub struct PeerState {
    pub id: String,
    pub endpoint: String,
    pub pubkey: String,
    #[orca(
        optional,
        description = "Unix seconds of the last completed handshake; `None` = never."
    )]
    pub latest_handshake: Option<u64>,
}

#[derive::orca_struct(
    verbatim,
    description = "Live state of one tunnel, as read from a provider."
)]
pub struct TunnelState {
    #[orca(description = "Provider that reported this tunnel (registry key).")]
    pub provider: String,
    #[orca(description = "Stable id of the tunnel within its provider.")]
    pub id: String,
    #[orca(description = "Interface/device name (e.g. `wg0`).")]
    pub device: String,
    pub enabled: bool,
    #[orca(description = "Local tunnel address in CIDR form.")]
    pub local_address: String,
    #[orca(default)]
    pub peers: Vec<PeerState>,
}

#[derive::orca_struct(verbatim, description = "The remote peer a tunnel is pointed at.")]
pub struct PeerSpec {
    pub pubkey: String,
    pub endpoint_host: String,
    pub endpoint_port: u16,
    #[orca(default)]
    pub allowed_ips: Vec<String>,
    #[orca(optional)]
    pub keepalive_secs: Option<u16>,
}

#[derive::orca_struct(
    verbatim,
    description = "Settings to apply to one tunnel, routed to the named provider."
)]
pub struct TunnelApply {
    #[orca(description = "Provider registry name that owns the tunnel.")]
    pub provider: String,
    pub tunnel_id: String,
    #[orca(description = "Local tunnel address in CIDR form.")]
    pub local_address: String,
    pub peer: PeerSpec,
    #[orca(default)]
    pub dns: Vec<String>,
}

#[derive::orca_struct(
    default,
    verbatim,
    description = "Result of a [`TunnelProvider::apply`]."
)]
pub struct TunnelApplyOutcome {
    pub changed: bool,
    #[orca(
        default,
        description = "Human-readable list of the settings that were changed."
    )]
    pub applied: Vec<String>,
}

#[derive::orca_struct(
    verbatim,
    description = "Set a firewall port alias to exactly `ports`."
)]
pub struct PortAliasSet {
    pub alias: String,
    #[orca(default)]
    pub ports: Vec<u16>,
}

#[derive::orca_struct(
    copy,
    default,
    verbatim,
    description = "Result of a [`TunnelProvider::port_alias_set`]."
)]
pub struct PortAliasOutcome {
    pub changed: bool,
}

#[derive::orca_struct(
    verbatim,
    description = "Arguments to set a port alias, routed to the named provider."
)]
pub struct PortAliasSetArgs {
    #[orca(description = "Provider registry name that owns the alias.")]
    pub provider: String,
    pub set: PortAliasSet,
}

#[derive::orca_struct(
    verbatim,
    description = "One provider whose `list` failed during a fan-out."
)]
pub struct TunnelListError {
    pub provider: String,
    pub error: String,
}

#[derive::orca_struct(
    default,
    verbatim,
    description = "Result of a `list` fan-out: every tunnel that was read, plus the providers that failed."
)]
pub struct TunnelList {
    pub tunnels: Vec<TunnelState>,
    #[orca(default)]
    pub errors: Vec<TunnelListError>,
}

#[derive::orca_seam(domain = "tunnel", register = register_provider, deregister = deregister_provider)]
pub trait TunnelProvider: Send + Sync {
    #[orca_seam(name)]
    fn name(&self) -> &str;

    fn list(&self, query: TunnelQuery) -> BoxFuture<'_, Result<Vec<TunnelState>>>;

    fn apply(&self, apply: TunnelApply) -> BoxFuture<'_, Result<TunnelApplyOutcome>>;

    fn port_alias_set(&self, set: PortAliasSet) -> BoxFuture<'_, Result<PortAliasOutcome>>;
}

static GLOBAL: LazyLock<RwLock<Vec<Arc<dyn TunnelProvider>>>> =
    LazyLock::new(|| RwLock::new(Vec::new()));

pub fn register_provider(provider: Arc<dyn TunnelProvider>) {
    let mut g = GLOBAL.write().unwrap_or_else(PoisonError::into_inner);
    let name = provider.name().to_owned();
    if let Some(slot) = g.iter_mut().find(|p| p.name() == name) {
        *slot = provider;
    } else {
        g.push(provider);
    }
}

pub fn providers() -> Vec<Arc<dyn TunnelProvider>> {
    GLOBAL
        .read()
        .unwrap_or_else(PoisonError::into_inner)
        .clone()
}

pub fn deregister_provider(name: &str) -> bool {
    let mut g = GLOBAL.write().unwrap_or_else(PoisonError::into_inner);
    let before = g.len();
    g.retain(|p| p.name() != name);
    before != g.len()
}

pub async fn list(query: TunnelQuery) -> TunnelList {
    let mut out = TunnelList::default();
    for p in providers() {
        match p.list(query.clone()).await {
            Ok(tunnels) => out.tunnels.extend(tunnels.into_iter().map(|mut t| {
                p.name().clone_into(&mut t.provider);
                t
            })),
            Err(e) => out.errors.push(TunnelListError {
                provider: p.name().to_owned(),
                error: format!("{e:#}"),
            }),
        }
    }
    out
}

pub fn provider_named(name: &str) -> Result<Arc<dyn TunnelProvider>> {
    providers()
        .into_iter()
        .find(|p| p.name() == name)
        .ok_or_else(|| anyhow::anyhow!("no tunnel provider named '{name}'"))
}

pub async fn apply(apply: TunnelApply) -> Result<TunnelApplyOutcome> {
    provider_named(&apply.provider)?.apply(apply).await
}

pub async fn port_alias_set(args: PortAliasSetArgs) -> Result<PortAliasOutcome> {
    provider_named(&args.provider)?
        .port_alias_set(args.set)
        .await
}

#[cfg(feature = "in-process")]
pub use crate::backend_thunk::InvokeThunk;

pub async fn dispatch_op(
    provider: &dyn TunnelProvider,
    op: &str,
    args: JsonRpcValue,
) -> std::result::Result<JsonRpcValue, JsonRpcValue> {
    match op {
        TunnelProviderOp::LIST => {
            let out = provider
                .list(decode_args(op, args)?)
                .await
                .map_err(op_failed)?;
            encode_reply(&out)
        }
        TunnelProviderOp::APPLY => {
            let out = provider
                .apply(decode_args(op, args)?)
                .await
                .map_err(op_failed)?;
            encode_reply(&out)
        }
        TunnelProviderOp::PORT_ALIAS_SET => {
            let out = provider
                .port_alias_set(decode_args(op, args)?)
                .await
                .map_err(op_failed)?;
            encode_reply(&out)
        }
        other => Err(op_error(format!("unknown tunnel op: {other}"))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    struct FakeTunnel {
        name: String,
        fail_list: bool,
        applied: Arc<Mutex<Vec<String>>>,
    }

    fn fake(name: &str) -> FakeTunnel {
        FakeTunnel {
            name: name.into(),
            fail_list: false,
            applied: Arc::new(Mutex::new(Vec::new())),
        }
    }

    impl TunnelProvider for FakeTunnel {
        fn name(&self) -> &str {
            &self.name
        }
        fn list(&self, _query: TunnelQuery) -> BoxFuture<'_, Result<Vec<TunnelState>>> {
            let fail = self.fail_list;
            Box::pin(async move {
                if fail {
                    anyhow::bail!("firewall unreachable");
                }
                Ok(vec![TunnelState {
                    provider: "self-reported".into(),
                    id: "wg0".into(),
                    device: "wg0".into(),
                    enabled: true,
                    local_address: "10.0.9.2/32".into(),
                    peers: vec![],
                }])
            })
        }
        fn apply(&self, apply: TunnelApply) -> BoxFuture<'_, Result<TunnelApplyOutcome>> {
            self.applied.lock().unwrap().push(apply.tunnel_id.clone());
            Box::pin(async move {
                Ok(TunnelApplyOutcome {
                    changed: true,
                    applied: vec![format!("local_address={}", apply.local_address)],
                })
            })
        }
        fn port_alias_set(&self, _set: PortAliasSet) -> BoxFuture<'_, Result<PortAliasOutcome>> {
            Box::pin(async move { Ok(PortAliasOutcome { changed: true }) })
        }
    }

    fn sample_apply(provider: &str, tunnel_id: &str) -> TunnelApply {
        TunnelApply {
            provider: provider.into(),
            tunnel_id: tunnel_id.into(),
            local_address: "10.0.9.2/32".into(),
            peer: PeerSpec {
                pubkey: "pk".into(),
                endpoint_host: "vpn.example".into(),
                endpoint_port: 51820,
                allowed_ips: vec!["0.0.0.0/0".into()],
                keepalive_secs: Some(25),
            },
            dns: vec!["10.0.9.1".into()],
        }
    }

    #[tokio::test]
    async fn fan_out_and_route() {
        register_provider(Arc::new(fake("tunnel-test")));
        let s = list(TunnelQuery::default()).await;
        assert!(
            s.tunnels
                .iter()
                .any(|t| t.provider == "tunnel-test" && t.enabled)
        );
        assert!(!s.tunnels.iter().any(|t| t.provider == "self-reported"));

        let out = apply(sample_apply("tunnel-test", "wg0"))
            .await
            .expect("routes");
        assert!(out.changed);
        assert_eq!(out.applied, vec!["local_address=10.0.9.2/32".to_owned()]);

        let out = port_alias_set(PortAliasSetArgs {
            provider: "tunnel-test".into(),
            set: PortAliasSet {
                alias: "vpn_fwd".into(),
                ports: vec![51413],
            },
        })
        .await
        .expect("routes");
        assert!(out.changed);
        assert!(deregister_provider("tunnel-test"));
    }

    #[tokio::test]
    async fn apply_hits_only_the_named_provider_when_ids_collide() {
        let a = fake("tunnel-dup-a");
        let b = fake("tunnel-dup-b");
        let (a_hits, b_hits) = (Arc::clone(&a.applied), Arc::clone(&b.applied));
        register_provider(Arc::new(a));
        register_provider(Arc::new(b));

        apply(sample_apply("tunnel-dup-b", "wg0"))
            .await
            .expect("routes");
        assert!(a_hits.lock().unwrap().is_empty());
        assert_eq!(*b_hits.lock().unwrap(), vec!["wg0".to_owned()]);

        assert!(deregister_provider("tunnel-dup-a"));
        assert!(deregister_provider("tunnel-dup-b"));
    }

    #[tokio::test]
    async fn failing_list_is_reported_in_errors() {
        let mut broken = fake("tunnel-broken");
        broken.fail_list = true;
        register_provider(Arc::new(broken));

        let s = list(TunnelQuery::default()).await;
        let e = s
            .errors
            .iter()
            .find(|e| e.provider == "tunnel-broken")
            .expect("broken provider reported");
        assert!(e.error.contains("firewall unreachable"));
        assert!(!s.tunnels.iter().any(|t| t.provider == "tunnel-broken"));
        assert!(deregister_provider("tunnel-broken"));
    }

    #[tokio::test]
    async fn unknown_provider_errors() {
        let err = apply(sample_apply("tunnel-nope", "wg0")).await.unwrap_err();
        assert!(
            err.to_string()
                .contains("no tunnel provider named 'tunnel-nope'")
        );
        assert!(
            port_alias_set(PortAliasSetArgs {
                provider: "nope".into(),
                set: PortAliasSet {
                    alias: "a".into(),
                    ports: vec![],
                },
            })
            .await
            .is_err()
        );
    }

    #[cfg(feature = "in-process")]
    fn bridge(provider: Arc<dyn TunnelProvider>) -> InvokeThunk {
        Arc::new(move |op: &str, args, _call| {
            tokio::runtime::Handle::current().block_on(dispatch_op(provider.as_ref(), op, args))
        })
    }

    #[cfg(feature = "in-process")]
    #[tokio::test]
    async fn subprocess_round_trip_covers_every_op() {
        let backend = fake("tunnel-rt-backend");
        let hits = Arc::clone(&backend.applied);
        register_from_def("tunnel-rt".into(), bridge(Arc::new(backend))).unwrap();
        let proxy = provider_named("tunnel-rt").expect("proxy registered");

        let tunnels = proxy.list(TunnelQuery::default()).await.expect("list");
        assert_eq!(tunnels.len(), 1);
        assert_eq!(tunnels[0].local_address, "10.0.9.2/32");

        let out = proxy
            .apply(sample_apply("tunnel-rt", "wg7"))
            .await
            .expect("apply");
        assert!(out.changed);
        assert_eq!(*hits.lock().unwrap(), vec!["wg7".to_owned()]);

        let out = proxy
            .port_alias_set(PortAliasSet {
                alias: "vpn_fwd".into(),
                ports: vec![51413],
            })
            .await
            .expect("port_alias_set");
        assert!(out.changed);
        assert!(deregister_provider("tunnel-rt"));
    }

    #[cfg(feature = "in-process")]
    #[tokio::test]
    async fn subprocess_provider_error_is_rendered() {
        let mut backend = fake("tunnel-rt-err-backend");
        backend.fail_list = true;
        register_from_def("tunnel-rt-err".into(), bridge(Arc::new(backend))).unwrap();
        let err = provider_named("tunnel-rt-err")
            .unwrap()
            .list(TunnelQuery::default())
            .await
            .unwrap_err()
            .to_string();
        assert_eq!(
            err,
            "tunnel 'tunnel-rt-err' list failed: firewall unreachable"
        );
        assert!(deregister_provider("tunnel-rt-err"));
    }

    #[cfg(feature = "in-process")]
    #[tokio::test]
    async fn subprocess_structured_error_and_bad_json_are_rendered() {
        let invoke: InvokeThunk = Arc::new(|op: &str, _args, _call| match op {
            TunnelProviderOp::LIST => Err(serde_json::json!({"code": 7})),
            _ => Ok(serde_json::json!("not an outcome")),
        });
        register_from_def("tunnel-rt-raw".into(), invoke).unwrap();
        let proxy = provider_named("tunnel-rt-raw").unwrap();
        let err = proxy
            .list(TunnelQuery::default())
            .await
            .unwrap_err()
            .to_string();
        assert_eq!(err, r#"tunnel 'tunnel-rt-raw' list failed: {"code":7}"#);
        let err = proxy
            .apply(sample_apply("tunnel-rt-raw", "wg0"))
            .await
            .unwrap_err()
            .to_string();
        assert!(
            err.starts_with("tunnel 'tunnel-rt-raw' apply returned invalid JSON:"),
            "{err}"
        );
        assert!(deregister_provider("tunnel-rt-raw"));
    }

    #[tokio::test]
    async fn dispatch_op_rejects_unknown_op_and_bad_args() {
        let backend = fake("tunnel-dispatch");
        let err = dispatch_op(&backend, "teardown", serde_json::json!({}))
            .await
            .unwrap_err();
        assert_eq!(err, serde_json::json!("unknown tunnel op: teardown"));
        let err = dispatch_op(
            &backend,
            TunnelProviderOp::APPLY,
            serde_json::json!({"provider": 1}),
        )
        .await
        .unwrap_err();
        assert!(
            err.as_str().unwrap().starts_with("decode apply args:"),
            "{err}"
        );
    }
}
