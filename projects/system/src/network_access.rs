//! `network.access.*`: put a person on a provider's private network with reach
//! to exactly their granted services and hosts. A service grant resolves to
//! the addresses behind its ingress (`fqdn` routes on its registered
//! instances), so a provider only ever receives concrete [`AccessTarget`]s.
//! Every write is admin-only and audited, whether it arrives as a tool call or
//! from the invite flow calling [`provision`] directly.

use std::collections::BTreeSet;
use std::net::IpAddr;

use anyhow::{Result, anyhow, bail};
use contract::network_access::{
    self as na, AccessChange, AccessGrant, AccessTarget, ApplyReq, DeviceList, Enrollment,
    Principal, Protocol, ProvisionReq, RevokeReport, RevokeReq,
};
use derive::orca_tool;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use utils::id::Id;
use utils::route::Route;

const INGRESS_KIND: &str = "fqdn";

#[derive(Debug, PartialEq, Eq)]
struct Ingress {
    hostname: String,
    port: u16,
}

fn ingress_of<'a>(
    service: &str,
    routes: impl IntoIterator<Item = &'a Route>,
) -> Result<Vec<Ingress>> {
    let mut out = Vec::new();
    for r in routes
        .into_iter()
        .filter(|r| r.enabled && r.kind == INGRESS_KIND)
    {
        let port = match (r.port, r.scheme.as_deref()) {
            (Some(p), _) => p,
            (None, Some("https")) => 443,
            (None, Some("http")) => 80,
            (None, scheme) => bail!(
                "service `{service}` ingress `{}` has no port, and scheme {scheme:?} has no default",
                r.value
            ),
        };
        out.push(Ingress {
            hostname: r.value.clone(),
            port,
        });
    }
    if out.is_empty() {
        bail!(
            "service `{service}` has no ingress: register an enabled `{INGRESS_KIND}` route on one of its instances"
        );
    }
    Ok(out)
}

async fn addresses_of(hostname: &str, port: u16) -> Result<Vec<IpAddr>> {
    if let Ok(ip) = hostname.parse::<IpAddr>() {
        return Ok(vec![ip]);
    }
    let found: BTreeSet<IpAddr> = tokio::net::lookup_host((hostname, port))
        .await
        .map_err(|e| anyhow!("resolve ingress `{hostname}`: {e}"))?
        .map(|a| a.ip())
        .collect();
    if found.is_empty() {
        bail!("ingress `{hostname}` resolved to no address");
    }
    Ok(found.into_iter().collect())
}

fn check_host(address: IpAddr, port: u16) -> Result<()> {
    let broadcast = matches!(address, IpAddr::V4(v4) if v4.is_broadcast());
    if address.is_unspecified() || address.is_multicast() || address.is_loopback() || broadcast {
        bail!("host grant `{address}` is not a single reachable host");
    }
    if port == 0 {
        bail!("host grant `{address}` needs a port");
    }
    Ok(())
}

fn push(out: &mut Vec<AccessTarget>, t: AccessTarget) {
    if !out
        .iter()
        .any(|o| o.address == t.address && o.port == t.port && o.protocol == t.protocol)
    {
        out.push(t);
    }
}

async fn targets_of_service(
    out: &mut Vec<AccessTarget>,
    service: &str,
    ingress: Vec<Ingress>,
) -> Result<()> {
    for ing in ingress {
        for address in addresses_of(&ing.hostname, ing.port).await? {
            push(
                out,
                AccessTarget {
                    grant: service.to_string(),
                    address,
                    port: ing.port,
                    protocol: Protocol::Tcp,
                    hostname: Some(ing.hostname.clone()),
                },
            );
        }
    }
    Ok(())
}

/// Resolve grants to the exact addresses they allow. A service with no
/// registered ingress is refused rather than granted nothing silently.
pub async fn resolve_targets(grants: &[AccessGrant]) -> Result<Vec<AccessTarget>> {
    let mut out = Vec::new();
    for g in grants {
        match g {
            AccessGrant::Service { name } => {
                let rows = crate::service_instance::instances_of(name)?;
                let ingress = ingress_of(name, rows.iter().flat_map(|r| r.routes.iter()))?;
                targets_of_service(&mut out, name, ingress).await?;
            }
            AccessGrant::Host {
                address,
                port,
                protocol,
            } => {
                check_host(*address, *port)?;
                push(
                    &mut out,
                    AccessTarget {
                        grant: address.to_string(),
                        address: *address,
                        port: *port,
                        protocol: *protocol,
                        hostname: None,
                    },
                );
            }
        }
    }
    Ok(out)
}

fn audit(
    by: &str,
    op: &str,
    provider: &str,
    principal: &Principal,
    outcome: Result<&AccessChange, &anyhow::Error>,
) {
    match outcome {
        Ok(c) => tracing::info!(
            target: "audit",
            caller = %by,
            op,
            provider,
            user = %principal.id,
            dry_run = c.dry_run,
            changed = c.changed,
            added = c.added.len(),
            removed = c.removed.len(),
            "network access"
        ),
        Err(e) => tracing::warn!(
            target: "audit",
            caller = %by,
            op,
            provider,
            user = %principal.id,
            error = %format!("{e:#}"),
            "network access refused"
        ),
    }
}

pub async fn provision(
    by: &str,
    provider: &str,
    principal: Principal,
    invite_id: Id,
    grants: &[AccessGrant],
    dry_run: bool,
) -> Result<Enrollment> {
    let out = async {
        let p = na::provider_named(provider)?;
        let targets = resolve_targets(grants).await?;
        p.provision_user(ProvisionReq {
            principal: principal.clone(),
            invite_id,
            targets,
            dry_run,
        })
        .await
    }
    .await;
    audit(
        by,
        "provision",
        provider,
        &principal,
        out.as_ref().map(|e| &e.access),
    );
    out
}

pub async fn apply(
    by: &str,
    provider: &str,
    principal: Principal,
    grants: &[AccessGrant],
    dry_run: bool,
) -> Result<AccessChange> {
    let out = async {
        let p = na::provider_named(provider)?;
        let targets = resolve_targets(grants).await?;
        p.apply_grants(ApplyReq {
            principal: principal.clone(),
            targets,
            dry_run,
        })
        .await
    }
    .await;
    audit(by, "apply", provider, &principal, out.as_ref());
    out
}

pub async fn revoke(
    by: &str,
    provider: &str,
    principal: Principal,
    enrollment_ref: Option<String>,
    dry_run: bool,
) -> Result<RevokeReport> {
    let out = async {
        na::provider_named(provider)?
            .revoke_user(RevokeReq {
                principal: principal.clone(),
                enrollment_ref,
                dry_run,
            })
            .await
    }
    .await;
    audit(
        by,
        "revoke",
        provider,
        &principal,
        out.as_ref().map(|r| &r.access),
    );
    out
}

pub async fn devices(provider: &str, principal: Principal) -> Result<DeviceList> {
    na::provider_named(provider)?.list_devices(principal).await
}

fn caller_name(ctx: &contract::ToolCtx) -> Result<String> {
    ctx.verified_caller()
        .cloned()
        .or_else(|| ctx.caller())
        .map(|c| c.username)
        .filter(|u| !u.is_empty())
        .ok_or_else(|| anyhow!("no caller identity"))
}

fn parse_grant(s: &str) -> std::result::Result<AccessGrant, String> {
    serde_json::from_str(s).map_err(|e| e.to_string())
}

macro_rules! principal_of {
    ($args:expr) => {
        Principal {
            id: $args.user_id,
            display_name: $args.display_name.unwrap_or_default(),
            email: $args.email,
            login: $args.login,
        }
    };
}

#[derive(clap::Args, Serialize, Deserialize, JsonSchema, Debug)]
#[serde(rename_all = "camelCase")]
pub struct NetworkAccessCreateArgs {
    /// The provider plugin, e.g. `tailscale`.
    #[arg(long)]
    #[serde(default)]
    pub provider: String,
    /// The orca user.
    #[arg(long)]
    pub user_id: Id,
    #[arg(long)]
    #[serde(default)]
    pub display_name: Option<String>,
    /// Where the provider sends its invitation.
    #[arg(long)]
    #[serde(default)]
    pub email: Option<String>,
    /// The user's login on the provider when it differs from `email`.
    #[arg(long)]
    #[serde(default)]
    pub login: Option<String>,
    /// The orca invite this enrollment belongs to.
    #[arg(long)]
    pub invite_id: Id,
    /// One grant per flag, as JSON: `{"kind":"service","name":"sonarr"}` or
    /// `{"kind":"host","address":"10.0.0.53","port":53,"protocol":"udp"}`.
    #[arg(long = "grant", value_parser = parse_grant)]
    #[serde(default)]
    pub grants: Vec<AccessGrant>,
}

#[derive(clap::Args, Serialize, Deserialize, JsonSchema, Debug)]
#[serde(rename_all = "camelCase")]
pub struct NetworkAccessUpdateArgs {
    /// The provider plugin, e.g. `tailscale`.
    #[arg(long)]
    #[serde(default)]
    pub provider: String,
    /// The orca user.
    #[arg(long)]
    pub user_id: Id,
    #[arg(long)]
    #[serde(default)]
    pub display_name: Option<String>,
    /// Where the provider sends its invitation.
    #[arg(long)]
    #[serde(default)]
    pub email: Option<String>,
    /// The user's login on the provider when it differs from `email`.
    #[arg(long)]
    #[serde(default)]
    pub login: Option<String>,
    /// The complete grant set; anything not listed is removed. One per flag, as
    /// JSON (see `network.access.create`).
    #[arg(long = "grant", value_parser = parse_grant)]
    #[serde(default)]
    pub grants: Vec<AccessGrant>,
}

#[derive(clap::Args, Serialize, Deserialize, JsonSchema, Debug)]
#[serde(rename_all = "camelCase")]
pub struct NetworkAccessDeleteArgs {
    /// The provider plugin, e.g. `tailscale`.
    #[arg(long)]
    #[serde(default)]
    pub provider: String,
    /// The orca user.
    #[arg(long)]
    pub user_id: Id,
    #[arg(long)]
    #[serde(default)]
    pub display_name: Option<String>,
    /// Where the provider sends its invitation.
    #[arg(long)]
    #[serde(default)]
    pub email: Option<String>,
    /// The user's login on the provider when it differs from `email`.
    #[arg(long)]
    #[serde(default)]
    pub login: Option<String>,
    /// `enrollmentRef` from `network.access.create`, so a pending invitation is
    /// withdrawn too.
    #[arg(long)]
    #[serde(default)]
    pub enrollment_ref: Option<String>,
}

#[derive(clap::Args, Serialize, Deserialize, JsonSchema, Debug)]
#[serde(rename_all = "camelCase")]
pub struct NetworkAccessPrincipalArgs {
    /// The provider plugin, e.g. `tailscale`.
    #[arg(long)]
    #[serde(default)]
    pub provider: String,
    /// The orca user.
    #[arg(long)]
    pub user_id: Id,
    #[arg(long)]
    #[serde(default)]
    pub display_name: Option<String>,
    /// Where the provider sends its invitation.
    #[arg(long)]
    #[serde(default)]
    pub email: Option<String>,
    /// The user's login on the provider when it differs from `email`.
    #[arg(long)]
    #[serde(default)]
    pub login: Option<String>,
}

// A peer that predates `dryRun` would apply; an empty provider makes it refuse.
fn neutralize_create(args: &mut NetworkAccessCreateArgs) {
    args.provider.clear();
}

fn neutralize_update(args: &mut NetworkAccessUpdateArgs) {
    args.provider.clear();
}

fn neutralize_delete(args: &mut NetworkAccessDeleteArgs) {
    args.provider.clear();
}

/// [MUTATES STATE] Enroll a user on the provider's network with reach to only
/// their grants: writes their access rule, then sends the provider's
/// invitation. Returns the join link and steps for the user. `dryRun`
/// validates the rule change and sends nothing.
#[orca_tool(
    domain = "network.access",
    verb = "create",
    role = "admin",
    data_mutation = false,
    execute_gated = false,
    dry_run_aware = true,
    dry_run_neutralize = neutralize_create
)]
async fn network_access_create(
    args: NetworkAccessCreateArgs,
    ctx: &contract::ToolCtx,
) -> Result<Enrollment> {
    let by = caller_name(ctx)?;
    provision(
        &by,
        &args.provider,
        principal_of!(args),
        args.invite_id,
        &args.grants,
        ctx.dry_run(),
    )
    .await
}

/// [MUTATES STATE] Replace a user's network grants: their rule then allows
/// exactly these targets and nothing else. `dryRun` validates the rule change
/// without writing it.
#[orca_tool(
    domain = "network.access",
    verb = "update",
    role = "admin",
    data_mutation = false,
    execute_gated = false,
    dry_run_aware = true,
    dry_run_neutralize = neutralize_update
)]
async fn network_access_update(
    args: NetworkAccessUpdateArgs,
    ctx: &contract::ToolCtx,
) -> Result<AccessChange> {
    let by = caller_name(ctx)?;
    apply(
        &by,
        &args.provider,
        principal_of!(args),
        &args.grants,
        ctx.dry_run(),
    )
    .await
}

/// [MUTATES STATE] Revoke a user's network access: removes their rule, their
/// devices and any pending invitation. `dryRun` reports what would go.
#[orca_tool(
    domain = "network.access",
    verb = "delete",
    role = "admin",
    data_mutation = false,
    execute_gated = false,
    dry_run_aware = true,
    dry_run_neutralize = neutralize_delete
)]
async fn network_access_delete(
    args: NetworkAccessDeleteArgs,
    ctx: &contract::ToolCtx,
) -> Result<RevokeReport> {
    let by = caller_name(ctx)?;
    revoke(
        &by,
        &args.provider,
        principal_of!(args),
        args.enrollment_ref,
        ctx.dry_run(),
    )
    .await
}

/// The devices a user has on the provider's network.
#[orca_tool(domain = "network.access.device", verb = "list", role = "admin")]
async fn network_access_device_list(
    args: NetworkAccessPrincipalArgs,
    _ctx: &contract::ToolCtx,
) -> Result<DeviceList> {
    devices(&args.provider, principal_of!(args)).await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn route(kind: &str, scheme: &str, value: &str, port: Option<u16>) -> Route {
        Route::new(kind, scheme, value, port)
    }

    #[test]
    fn ingress_is_the_enabled_fqdn_routes_with_scheme_default_ports() {
        let mut off = route("fqdn", "https", "old.example.com", None);
        off.enabled = false;
        let routes = [
            route("lan_v4", "http", "10.0.0.20", Some(8989)),
            route("fqdn", "https", "sonarr.example.com", None),
            route("fqdn", "http", "sonarr.lan", None),
            route("fqdn", "https", "alt.example.com", Some(8443)),
            off,
        ];
        assert_eq!(
            ingress_of("sonarr", &routes).unwrap(),
            vec![
                Ingress {
                    hostname: "sonarr.example.com".into(),
                    port: 443
                },
                Ingress {
                    hostname: "sonarr.lan".into(),
                    port: 80
                },
                Ingress {
                    hostname: "alt.example.com".into(),
                    port: 8443
                },
            ]
        );
    }

    #[test]
    fn a_service_without_ingress_is_refused() {
        let routes = [route("lan_v4", "http", "10.0.0.20", Some(8989))];
        let err = ingress_of("sonarr", &routes).unwrap_err().to_string();
        assert!(err.contains("has no ingress"), "{err}");
        let routes = [route("fqdn", "ws", "x.example.com", None)];
        assert!(ingress_of("x", &routes).is_err());
    }

    #[tokio::test]
    async fn service_targets_are_tcp_to_each_ingress_address() {
        let mut out = Vec::new();
        targets_of_service(
            &mut out,
            "sonarr",
            vec![
                Ingress {
                    hostname: "10.0.0.16".into(),
                    port: 443,
                },
                Ingress {
                    hostname: "10.0.0.16".into(),
                    port: 443,
                },
            ],
        )
        .await
        .unwrap();
        assert_eq!(
            out,
            vec![AccessTarget {
                grant: "sonarr".into(),
                address: "10.0.0.16".parse().unwrap(),
                port: 443,
                protocol: Protocol::Tcp,
                hostname: Some("10.0.0.16".into()),
            }]
        );
    }

    #[tokio::test]
    async fn host_grants_pass_through_and_dedupe() {
        let grants = vec![
            AccessGrant::Host {
                address: "10.0.0.53".parse().unwrap(),
                port: 53,
                protocol: Protocol::Udp,
            },
            AccessGrant::Host {
                address: "10.0.0.53".parse().unwrap(),
                port: 53,
                protocol: Protocol::Udp,
            },
            AccessGrant::Host {
                address: "10.0.0.53".parse().unwrap(),
                port: 53,
                protocol: Protocol::Tcp,
            },
        ];
        let t = resolve_targets(&grants).await.unwrap();
        assert_eq!(t.len(), 2);
        assert_eq!(t[0].grant, "10.0.0.53");
        assert_eq!(t[0].protocol, Protocol::Udp);
        assert_eq!(t[1].protocol, Protocol::Tcp);
    }

    #[tokio::test]
    async fn host_grants_must_name_one_reachable_host_and_port() {
        for (addr, port) in [
            ("0.0.0.0", 80),
            ("::", 80),
            ("127.0.0.1", 80),
            ("255.255.255.255", 80),
            ("224.0.0.1", 80),
            ("10.0.0.5", 0),
        ] {
            let g = [AccessGrant::Host {
                address: addr.parse().unwrap(),
                port,
                protocol: Protocol::Tcp,
            }];
            assert!(resolve_targets(&g).await.is_err(), "{addr}:{port}");
        }
    }

    #[tokio::test]
    async fn an_unknown_provider_is_refused() {
        let principal = Principal {
            id: "01900000-0000-7000-8000-0000000000a1".parse().unwrap(),
            display_name: String::new(),
            email: None,
            login: None,
        };
        let err = apply("admin", "na-nope", principal, &[], true)
            .await
            .unwrap_err()
            .to_string();
        assert!(err.contains("no network access provider"), "{err}");
    }

    #[test]
    fn neutralized_args_name_no_provider() {
        let mut a = NetworkAccessDeleteArgs {
            provider: "tailscale".into(),
            user_id: "01900000-0000-7000-8000-0000000000a1".parse().unwrap(),
            display_name: None,
            email: None,
            login: None,
            enrollment_ref: Some("29214".into()),
        };
        neutralize_delete(&mut a);
        assert!(a.provider.is_empty());
    }

    #[test]
    fn grants_parse_from_the_cli_as_json() {
        assert_eq!(
            parse_grant(r#"{"kind":"service","name":"plex"}"#).unwrap(),
            AccessGrant::Service {
                name: "plex".into()
            }
        );
        assert!(parse_grant("plex").is_err());
    }
}
