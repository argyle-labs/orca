//! Network-access seam: put a person on a private network with reach to exactly
//! the targets they were granted. Core resolves grants to concrete
//! [`AccessTarget`]s; a provider only maps principals and targets onto its own
//! users, rules and devices. One provider serves any number of registered
//! networks, each named by the [`Network`] in every request. A subprocess
//! plugin registers through [`register_from_def`] for
//! `domain = "network_access"`.

#![allow(
    clippy::disallowed_types,
    reason = "untyped JSON at the plugin invoke boundary"
)]

use std::collections::BTreeMap;
use std::net::IpAddr;
use std::sync::{Arc, LazyLock, RwLock};

use anyhow::Result;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use utils::id::Id;

use crate::BoxFuture;

/// One registered network a provider serves: a tailnet, a headscale server, a
/// WireGuard interface. `settings` are the provider's own non-secret options,
/// such as which tailnet or which secrets hold its credentials.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Network {
    pub id: Id,
    pub name: String,
    #[serde(default)]
    pub settings: BTreeMap<String, String>,
}

#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Principal {
    /// The orca user.
    pub id: Id,
    #[serde(default)]
    pub display_name: String,
    /// Where the provider sends its invitation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub email: Option<String>,
    /// The user's login on the provider when it differs from `email`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub login: Option<String>,
}

#[derive(
    Serialize, Deserialize, JsonSchema, Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord,
)]
#[serde(rename_all = "snake_case")]
pub enum Protocol {
    #[default]
    Tcp,
    Udp,
}

impl Protocol {
    pub fn as_str(self) -> &'static str {
        match self {
            Protocol::Tcp => "tcp",
            Protocol::Udp => "udp",
        }
    }
}

/// What an operator grants. Core resolves each to [`AccessTarget`]s.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum AccessGrant {
    /// A service, reached at its registered backend routes, else at an
    /// ingress no other service shares.
    Service { name: String },
    Host {
        address: IpAddr,
        port: u16,
        #[serde(default)]
        protocol: Protocol,
    },
}

/// One address and port a principal may reach.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct AccessTarget {
    /// The service name or host address this target was resolved from.
    pub grant: String,
    pub address: IpAddr,
    pub port: u16,
    #[serde(default)]
    pub protocol: Protocol,
    /// The name clients use for this target, when it is a service ingress.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hostname: Option<String>,
}

#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct ProvisionReq {
    pub network: Network,
    pub principal: Principal,
    pub invite_id: Id,
    pub targets: Vec<AccessTarget>,
    /// DNS resolvers core chose and checked; the provider grants port 53 on
    /// exactly these.
    #[serde(default)]
    pub resolvers: Vec<IpAddr>,
    #[serde(default)]
    pub dry_run: bool,
}

#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct ApplyReq {
    pub network: Network,
    pub principal: Principal,
    pub targets: Vec<AccessTarget>,
    /// DNS resolvers core chose and checked; the provider grants port 53 on
    /// exactly these.
    #[serde(default)]
    pub resolvers: Vec<IpAddr>,
    #[serde(default)]
    pub dry_run: bool,
}

#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct RevokeReq {
    pub network: Network,
    pub principal: Principal,
    /// [`Enrollment::enrollment_ref`] from provisioning, so a pending invitation
    /// is withdrawn too.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enrollment_ref: Option<String>,
    /// Revoke even when the login holds a provider admin role.
    #[serde(default)]
    pub allow_privileged_role: bool,
    /// Also remove the user's tagged devices, which may be shared infrastructure.
    #[serde(default)]
    pub remove_tagged_devices: bool,
    #[serde(default)]
    pub dry_run: bool,
}

/// A change to the provider's access rules for one principal.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, Default, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct AccessChange {
    pub dry_run: bool,
    pub changed: bool,
    /// Rules added, in the provider's own syntax.
    #[serde(default)]
    pub added: Vec<String>,
    /// Rules removed, in the provider's own syntax.
    #[serde(default)]
    pub removed: Vec<String>,
}

/// What a device presents to join: a pre-authorized key (headscale) or a
/// complete client configuration (WireGuard). Show it only to its user; its
/// `Debug` never prints the secret.
#[derive(Serialize, Deserialize, JsonSchema, Clone, PartialEq, Eq)]
#[serde(
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    tag = "kind"
)]
pub enum DeviceCredential {
    AuthKey {
        key: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        expires_at: Option<String>,
    },
    ClientConfig {
        file_name: String,
        content: String,
    },
}

#[derive(Serialize, Deserialize, JsonSchema, Clone, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Enrollment {
    /// Link the user opens to join. Anyone holding it can accept, so show it
    /// only to the invitee.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub join_url: Option<String>,
    /// The provider's handle for this enrollment; pass it back on revoke.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enrollment_ref: Option<String>,
    /// For networks a device joins with a key or config rather than a link.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub credential: Option<DeviceCredential>,
    /// Steps for the user, in order.
    pub instructions: Vec<String>,
    pub access: AccessChange,
}

#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct DevicesReq {
    pub network: Network,
    pub principal: Principal,
}

#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct NetworkReq {
    pub network: Network,
}

/// Add one more device for an enrolled user, on networks where devices are
/// issued rather than self-enrolled.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct IssueDeviceReq {
    pub network: Network,
    pub principal: Principal,
    pub device_name: String,
    /// The device's own public key, when it generated one; else the provider
    /// generates the keypair and returns it in the credential.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub public_key: Option<String>,
    #[serde(default)]
    pub dry_run: bool,
}

#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct IssuedDevice {
    pub device: NetworkDevice,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub credential: Option<DeviceCredential>,
}

#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct NetworkDevice {
    /// The provider's device id.
    pub device: String,
    pub name: String,
    #[serde(default)]
    pub addresses: Vec<String>,
    #[serde(default)]
    pub os: String,
    #[serde(default)]
    pub online: bool,
    #[serde(default)]
    pub last_seen: String,
}

#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct DeviceList {
    pub devices: Vec<NetworkDevice>,
}

#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct RevokeReport {
    pub access: AccessChange,
    pub devices_removed: Vec<NetworkDevice>,
    pub invites_removed: u32,
    /// The user's own accounts on the provider that were removed.
    #[serde(default)]
    pub accounts_removed: u32,
    /// Steps that failed; the others were still attempted.
    #[serde(default)]
    pub errors: Vec<String>,
}

/// Names under `domain` are resolved by `resolvers` on the provider's network.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct SplitDomain {
    pub domain: String,
    pub resolvers: Vec<IpAddr>,
}

/// The provider's split DNS, from which core picks the resolvers a grant needs.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, Default, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ResolverList {
    pub domains: Vec<SplitDomain>,
}

#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct WithdrawReq {
    pub network: Network,
    pub enrollment_ref: String,
}

#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct InviteWithdrawal {
    /// The invitation was still pending and is now withdrawn; `false` means it
    /// was already accepted or gone.
    pub was_pending: bool,
}

const REDACTED: &str = "<redacted>";

impl std::fmt::Debug for DeviceCredential {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::AuthKey { expires_at, .. } => f
                .debug_struct("AuthKey")
                .field("key", &REDACTED)
                .field("expires_at", expires_at)
                .finish(),
            Self::ClientConfig { file_name, .. } => f
                .debug_struct("ClientConfig")
                .field("file_name", file_name)
                .field("content", &REDACTED)
                .finish(),
        }
    }
}

impl std::fmt::Debug for Enrollment {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Enrollment")
            .field("join_url", &self.join_url.as_ref().map(|_| REDACTED))
            .field("enrollment_ref", &self.enrollment_ref)
            .field("credential", &self.credential)
            .field("instructions", &self.instructions)
            .field("access", &self.access)
            .finish()
    }
}

pub trait NetworkAccessProvider: Send + Sync {
    fn name(&self) -> &str;

    fn provision_user(&self, req: ProvisionReq) -> BoxFuture<'_, Result<Enrollment>>;

    fn revoke_user(&self, req: RevokeReq) -> BoxFuture<'_, Result<RevokeReport>>;

    fn list_devices(&self, req: DevicesReq) -> BoxFuture<'_, Result<DeviceList>>;

    fn apply_grants(&self, req: ApplyReq) -> BoxFuture<'_, Result<AccessChange>>;

    fn withdraw_invite(&self, req: WithdrawReq) -> BoxFuture<'_, Result<InviteWithdrawal>>;

    fn dns_resolvers(&self, req: NetworkReq) -> BoxFuture<'_, Result<ResolverList>>;

    /// Refused by providers whose devices enroll themselves.
    fn issue_device(&self, req: IssueDeviceReq) -> BoxFuture<'_, Result<IssuedDevice>>;
}

static GLOBAL: LazyLock<RwLock<Vec<Arc<dyn NetworkAccessProvider>>>> =
    LazyLock::new(|| RwLock::new(Vec::new()));

pub fn register_provider(provider: Arc<dyn NetworkAccessProvider>) {
    let mut g = GLOBAL.write().expect("network_access registry poisoned");
    let name = provider.name().to_string();
    if let Some(slot) = g.iter_mut().find(|p| p.name() == name) {
        *slot = provider;
    } else {
        g.push(provider);
    }
}

pub fn providers() -> Vec<Arc<dyn NetworkAccessProvider>> {
    GLOBAL
        .read()
        .expect("network_access registry poisoned")
        .clone()
}

pub fn deregister_provider(name: &str) -> bool {
    let mut g = GLOBAL.write().expect("network_access registry poisoned");
    let before = g.len();
    g.retain(|p| p.name() != name);
    before != g.len()
}

pub fn provider_named(name: &str) -> Result<Arc<dyn NetworkAccessProvider>> {
    providers()
        .into_iter()
        .find(|p| p.name() == name)
        .ok_or_else(|| anyhow::anyhow!("no network access provider named '{name}'"))
}

#[cfg(feature = "in-process")]
pub type InvokeThunk = Arc<
    dyn Fn(
            &str,
            serde_json::Value,
            Option<crate::invocation_scope::BackendCall>,
        ) -> std::result::Result<serde_json::Value, serde_json::Value>
        + Send
        + Sync
        + 'static,
>;

pub const PROVISION_OP: &str = "provision_user";
pub const REVOKE_OP: &str = "revoke_user";
pub const DEVICES_OP: &str = "list_devices";
pub const APPLY_OP: &str = "apply_grants";
pub const WITHDRAW_OP: &str = "withdraw_invite";
pub const RESOLVERS_OP: &str = "dns_resolvers";
pub const ISSUE_OP: &str = "issue_device";

pub async fn dispatch_op(
    provider: &dyn NetworkAccessProvider,
    op: &str,
    args: serde_json::Value,
) -> std::result::Result<serde_json::Value, serde_json::Value> {
    fn err(msg: impl Into<String>) -> serde_json::Value {
        serde_json::Value::String(msg.into())
    }
    fn dec<T: serde::de::DeserializeOwned>(
        op: &str,
        args: serde_json::Value,
    ) -> std::result::Result<T, serde_json::Value> {
        serde_json::from_value(args).map_err(|e| err(format!("decode {op} args: {e}")))
    }
    fn enc<T: Serialize>(
        out: Result<T>,
    ) -> std::result::Result<serde_json::Value, serde_json::Value> {
        let out = out.map_err(|e| err(format!("{e:#}")))?;
        serde_json::to_value(&out).map_err(|e| err(e.to_string()))
    }
    match op {
        PROVISION_OP => enc(provider.provision_user(dec(op, args)?).await),
        REVOKE_OP => enc(provider.revoke_user(dec(op, args)?).await),
        DEVICES_OP => enc(provider.list_devices(dec(op, args)?).await),
        APPLY_OP => enc(provider.apply_grants(dec(op, args)?).await),
        WITHDRAW_OP => enc(provider.withdraw_invite(dec(op, args)?).await),
        RESOLVERS_OP => enc(provider.dns_resolvers(dec(op, args)?).await),
        ISSUE_OP => enc(provider.issue_device(dec(op, args)?).await),
        other => Err(err(format!("unknown network_access op: {other}"))),
    }
}

#[cfg(feature = "in-process")]
pub fn register_from_def(name: String, invoke: InvokeThunk) -> Result<()> {
    register_provider(Arc::new(NetworkAccessProxy { name, invoke }));
    Ok(())
}

#[cfg(feature = "in-process")]
struct NetworkAccessProxy {
    name: String,
    invoke: InvokeThunk,
}

#[cfg(feature = "in-process")]
impl NetworkAccessProxy {
    fn call<A: Serialize, T: for<'de> Deserialize<'de>>(
        &self,
        op: &'static str,
        args: &A,
    ) -> BoxFuture<'_, Result<T>> {
        let invoke = self.invoke.clone();
        let name = self.name.clone();
        let args = serde_json::to_value(args);
        Box::pin(async move {
            let args = args.map_err(|e| anyhow::anyhow!("network_access {op}: encode: {e}"))?;
            let call = crate::invocation_scope::capture("network_access", &name);
            let out = tokio::task::spawn_blocking(move || invoke(op, args, call))
                .await
                .map_err(|e| anyhow::anyhow!("network_access '{name}' {op} task panicked: {e}"))?
                .map_err(|e| {
                    anyhow::anyhow!(
                        "network_access '{name}' {op} failed: {}",
                        crate::render_invoke_error(&e)
                    )
                })?;
            serde_json::from_value(out).map_err(|e| {
                anyhow::anyhow!("network_access '{name}' {op} returned invalid JSON: {e}")
            })
        })
    }
}

#[cfg(feature = "in-process")]
impl NetworkAccessProvider for NetworkAccessProxy {
    fn name(&self) -> &str {
        &self.name
    }

    fn provision_user(&self, req: ProvisionReq) -> BoxFuture<'_, Result<Enrollment>> {
        self.call(PROVISION_OP, &req)
    }

    fn revoke_user(&self, req: RevokeReq) -> BoxFuture<'_, Result<RevokeReport>> {
        self.call(REVOKE_OP, &req)
    }

    fn list_devices(&self, req: DevicesReq) -> BoxFuture<'_, Result<DeviceList>> {
        self.call(DEVICES_OP, &req)
    }

    fn apply_grants(&self, req: ApplyReq) -> BoxFuture<'_, Result<AccessChange>> {
        self.call(APPLY_OP, &req)
    }

    fn withdraw_invite(&self, req: WithdrawReq) -> BoxFuture<'_, Result<InviteWithdrawal>> {
        self.call(WITHDRAW_OP, &req)
    }

    fn dns_resolvers(&self, req: NetworkReq) -> BoxFuture<'_, Result<ResolverList>> {
        self.call(RESOLVERS_OP, &req)
    }

    fn issue_device(&self, req: IssueDeviceReq) -> BoxFuture<'_, Result<IssuedDevice>> {
        self.call(ISSUE_OP, &req)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const USER: &str = "01900000-0000-7000-8000-0000000000a1";
    const INVITE: &str = "01900000-0000-7000-8000-0000000000b2";

    fn network() -> Network {
        Network {
            id: "01900000-0000-7000-8000-0000000000c3".parse().unwrap(),
            name: "home".into(),
            settings: BTreeMap::from([("tailnet".into(), "example.com".into())]),
        }
    }

    fn principal() -> Principal {
        Principal {
            id: USER.parse().unwrap(),
            display_name: "Alice".into(),
            email: Some("alice@example.com".into()),
            login: None,
        }
    }

    fn target() -> AccessTarget {
        AccessTarget {
            grant: "sonarr".into(),
            address: "10.0.0.16".parse().unwrap(),
            port: 443,
            protocol: Protocol::Tcp,
            hostname: Some("sonarr.example.com".into()),
        }
    }

    struct FakeAccess(&'static str);

    impl NetworkAccessProvider for FakeAccess {
        fn name(&self) -> &str {
            self.0
        }
        fn provision_user(&self, req: ProvisionReq) -> BoxFuture<'_, Result<Enrollment>> {
            Box::pin(async move {
                Ok(Enrollment {
                    join_url: Some(format!("https://join.example/{}", req.invite_id)),
                    enrollment_ref: Some("inv-1".into()),
                    credential: None,
                    instructions: vec!["open the link".into()],
                    access: AccessChange {
                        dry_run: req.dry_run,
                        changed: !req.dry_run,
                        added: req.targets.iter().map(|t| t.grant.clone()).collect(),
                        removed: vec![],
                    },
                })
            })
        }
        fn revoke_user(&self, req: RevokeReq) -> BoxFuture<'_, Result<RevokeReport>> {
            Box::pin(async move {
                Ok(RevokeReport {
                    access: AccessChange {
                        dry_run: req.dry_run,
                        changed: true,
                        added: vec![],
                        removed: vec!["rule".into()],
                    },
                    devices_removed: vec![],
                    invites_removed: 1,
                    accounts_removed: 1,
                    errors: vec![],
                })
            })
        }
        fn list_devices(&self, req: DevicesReq) -> BoxFuture<'_, Result<DeviceList>> {
            let principal = req.principal;
            Box::pin(async move {
                Ok(DeviceList {
                    devices: vec![NetworkDevice {
                        device: "n1".into(),
                        name: format!("{}-phone", principal.display_name),
                        addresses: vec!["100.64.0.9".into()],
                        os: "iOS".into(),
                        online: true,
                        last_seen: String::new(),
                    }],
                })
            })
        }
        fn apply_grants(&self, req: ApplyReq) -> BoxFuture<'_, Result<AccessChange>> {
            Box::pin(async move {
                Ok(AccessChange {
                    dry_run: req.dry_run,
                    changed: true,
                    added: req.targets.iter().map(|t| t.address.to_string()).collect(),
                    removed: vec![],
                })
            })
        }
        fn withdraw_invite(&self, req: WithdrawReq) -> BoxFuture<'_, Result<InviteWithdrawal>> {
            Box::pin(async move {
                Ok(InviteWithdrawal {
                    was_pending: req.enrollment_ref == "inv-1",
                })
            })
        }
        fn issue_device(&self, req: IssueDeviceReq) -> BoxFuture<'_, Result<IssuedDevice>> {
            Box::pin(async move {
                Ok(IssuedDevice {
                    device: NetworkDevice {
                        device: "n2".into(),
                        name: req.device_name,
                        addresses: vec![],
                        os: String::new(),
                        online: false,
                        last_seen: String::new(),
                    },
                    credential: Some(DeviceCredential::AuthKey {
                        key: format!("key-for-{}", req.network.name),
                        expires_at: None,
                    }),
                })
            })
        }
        fn dns_resolvers(&self, _req: NetworkReq) -> BoxFuture<'_, Result<ResolverList>> {
            Box::pin(async {
                Ok(ResolverList {
                    domains: vec![SplitDomain {
                        domain: "example.com".into(),
                        resolvers: vec!["10.0.0.53".parse().unwrap()],
                    }],
                })
            })
        }
    }

    #[test]
    fn grants_decode_by_kind_with_tcp_default() {
        let g: Vec<AccessGrant> = serde_json::from_value(serde_json::json!([
            {"kind": "service", "name": "sonarr"},
            {"kind": "host", "address": "10.0.0.53", "port": 53, "protocol": "udp"},
            {"kind": "host", "address": "10.0.0.5", "port": 22},
        ]))
        .unwrap();
        assert_eq!(
            g[0],
            AccessGrant::Service {
                name: "sonarr".into()
            }
        );
        assert!(matches!(
            g[1],
            AccessGrant::Host {
                protocol: Protocol::Udp,
                ..
            }
        ));
        assert!(matches!(
            g[2],
            AccessGrant::Host {
                protocol: Protocol::Tcp,
                ..
            }
        ));
    }

    #[test]
    fn secrets_never_reach_debug_output() {
        let e = Enrollment {
            join_url: Some("https://login.example/uinv/secret-link".into()),
            enrollment_ref: Some("inv-1".into()),
            credential: Some(DeviceCredential::ClientConfig {
                file_name: "wg0.conf".into(),
                content: "PrivateKey = secret-key".into(),
            }),
            instructions: vec![],
            access: AccessChange::default(),
        };
        let key = IssuedDevice {
            device: NetworkDevice {
                device: "n1".into(),
                name: "laptop".into(),
                addresses: vec![],
                os: String::new(),
                online: false,
                last_seen: String::new(),
            },
            credential: Some(DeviceCredential::AuthKey {
                key: "hskey-secret".into(),
                expires_at: None,
            }),
        };
        let out = format!("{e:?} {key:?}");
        assert!(!out.contains("secret"), "{out}");
        assert!(out.contains("wg0.conf") && out.contains("inv-1"), "{out}");
    }

    #[test]
    fn a_host_grant_must_be_an_address() {
        assert!(
            serde_json::from_value::<AccessGrant>(serde_json::json!(
                {"kind": "host", "address": "caddy.example.com", "port": 443}
            ))
            .is_err()
        );
    }

    #[test]
    fn registry_replaces_by_name_and_deregisters() {
        register_provider(Arc::new(FakeAccess("na-test-reg")));
        register_provider(Arc::new(FakeAccess("na-test-reg")));
        assert_eq!(
            providers()
                .iter()
                .filter(|p| p.name() == "na-test-reg")
                .count(),
            1
        );
        assert!(deregister_provider("na-test-reg"));
        assert!(provider_named("na-test-reg").is_err());
    }

    #[tokio::test]
    async fn dispatch_op_rejects_unknown_op_and_bad_args() {
        let err = dispatch_op(&FakeAccess("x"), "teardown", serde_json::json!({}))
            .await
            .unwrap_err();
        assert_eq!(
            err,
            serde_json::json!("unknown network_access op: teardown")
        );
        let err = dispatch_op(
            &FakeAccess("x"),
            APPLY_OP,
            serde_json::json!({"principal": 1}),
        )
        .await
        .unwrap_err();
        assert!(
            err.as_str()
                .unwrap()
                .starts_with("decode apply_grants args:"),
            "{err}"
        );
    }

    #[cfg(feature = "in-process")]
    fn bridge(provider: Arc<dyn NetworkAccessProvider>) -> InvokeThunk {
        Arc::new(move |op: &str, args, _call| {
            tokio::runtime::Handle::current().block_on(dispatch_op(provider.as_ref(), op, args))
        })
    }

    #[cfg(feature = "in-process")]
    #[tokio::test]
    async fn subprocess_round_trip_covers_every_op() {
        register_from_def("na-test-rt".into(), bridge(Arc::new(FakeAccess("inner")))).unwrap();
        let proxy = provider_named("na-test-rt").unwrap();

        let e = proxy
            .provision_user(ProvisionReq {
                network: network(),
                principal: principal(),
                invite_id: INVITE.parse().unwrap(),
                targets: vec![target()],
                resolvers: vec![],
                dry_run: true,
            })
            .await
            .unwrap();
        assert_eq!(
            e.join_url.as_deref(),
            Some(format!("https://join.example/{INVITE}").as_str())
        );
        assert_eq!(e.enrollment_ref.as_deref(), Some("inv-1"));
        assert!(e.access.dry_run && !e.access.changed);
        assert_eq!(e.access.added, vec!["sonarr"]);

        let c = proxy
            .apply_grants(ApplyReq {
                network: network(),
                principal: principal(),
                targets: vec![target()],
                resolvers: vec![],
                dry_run: false,
            })
            .await
            .unwrap();
        assert_eq!(c.added, vec!["10.0.0.16"]);

        let d = proxy
            .list_devices(DevicesReq {
                network: network(),
                principal: principal(),
            })
            .await
            .unwrap();
        assert_eq!(d.devices[0].name, "Alice-phone");

        let r = proxy
            .revoke_user(RevokeReq {
                network: network(),
                principal: principal(),
                enrollment_ref: Some("inv-1".into()),
                allow_privileged_role: false,
                remove_tagged_devices: false,
                dry_run: false,
            })
            .await
            .unwrap();
        assert_eq!(r.invites_removed, 1);

        let w = proxy
            .withdraw_invite(WithdrawReq {
                network: network(),
                enrollment_ref: "inv-1".into(),
            })
            .await
            .unwrap();
        assert!(w.was_pending);

        let issued = proxy
            .issue_device(IssueDeviceReq {
                network: network(),
                principal: principal(),
                device_name: "laptop".into(),
                public_key: None,
                dry_run: false,
            })
            .await
            .unwrap();
        assert_eq!(
            issued.credential,
            Some(DeviceCredential::AuthKey {
                key: "key-for-home".into(),
                expires_at: None
            })
        );

        let dns = proxy
            .dns_resolvers(NetworkReq { network: network() })
            .await
            .unwrap();
        assert_eq!(
            dns.domains[0].resolvers,
            vec!["10.0.0.53".parse::<IpAddr>().unwrap()]
        );
        assert!(deregister_provider("na-test-rt"));
    }

    #[cfg(feature = "in-process")]
    #[tokio::test]
    async fn subprocess_errors_are_rendered() {
        let invoke: InvokeThunk = Arc::new(|_op: &str, _args, _call| {
            Err(serde_json::json!("policy changed concurrently"))
        });
        register_from_def("na-test-err".into(), invoke).unwrap();
        let err = provider_named("na-test-err")
            .unwrap()
            .list_devices(DevicesReq {
                network: network(),
                principal: principal(),
            })
            .await
            .unwrap_err()
            .to_string();
        assert_eq!(
            err,
            "network_access 'na-test-err' list_devices failed: policy changed concurrently"
        );
        assert!(deregister_provider("na-test-err"));
    }
}
