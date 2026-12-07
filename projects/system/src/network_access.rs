//! `network.access.*`: put an orca user on a provider's private network with
//! reach to exactly their granted services and hosts. A provider only ever
//! receives concrete, checked [`AccessTarget`]s and a [`Principal`] built from
//! the user record. Every write is admin-only, high risk and audited, whether
//! it arrives as a tool call or from the invite flow calling [`provision`].

use std::collections::BTreeSet;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use anyhow::{Result, anyhow, bail};
use contract::network_access::{
    self as na, AccessChange, AccessGrant, AccessTarget, ApplyReq, DeviceList, Enrollment,
    Principal, Protocol, ProvisionReq, RevokeReport, RevokeReq, WithdrawReq,
};
use db::network_enrollments::NetworkEnrollment;
use derive::orca_tool;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use utils::id::Id;
use utils::route::Route;
use utils::time::Timestamp;

const INGRESS_KIND: &str = "fqdn";
const BACKEND_KINDS: &[&str] = &["lan_v4", "lan_v6"];
const ORCA_PORTS: &[u16] = &[12000, 12001, 12002];
/// Tailscale's in-tunnel DNS and control addresses.
const QUAD100: &[IpAddr] = &[
    IpAddr::V4(Ipv4Addr::new(100, 100, 100, 100)),
    IpAddr::V6(Ipv6Addr::new(0xfd7a, 0x115c, 0xa1e0, 0, 0, 0, 0, 0x53)),
];
const GATEWAY_ENV: &[&str] = &["ORCA_ROUTER_GUARD_IP", "ORCA_DNS_EXPECTED_NAMESERVER"];

/// Addresses no grant may reach without `allow_control_plane`: the gateway,
/// orca's own listeners and hypervisor APIs. `None` port covers every port.
#[derive(Debug, Default)]
pub struct ControlPlane {
    denied: Vec<(IpAddr, Option<u16>)>,
    allow: bool,
}

impl ControlPlane {
    pub fn load(allow: bool) -> Result<Self> {
        let mut denied: Vec<(IpAddr, Option<u16>)> = QUAD100.iter().map(|a| (*a, None)).collect();
        for var in GATEWAY_ENV {
            if let Some(ip) = std::env::var(var).ok().and_then(|v| v.trim().parse().ok()) {
                denied.push((canonical(ip), None));
            }
        }
        for peer in db::pool::Db::process().read(db::mesh::list_peer_summaries)? {
            for r in peer.routes.iter() {
                if let Ok(ip) = r.value.parse::<IpAddr>() {
                    for port in ORCA_PORTS.iter().copied().chain([peer.port]) {
                        denied.push((canonical(ip), Some(port)));
                    }
                }
            }
        }
        for t in plugin_toolkit::deploy_target::targets() {
            if let Ok(u) = url::Url::parse(&t.endpoint())
                && let Some(host) = u.host_str()
                && let Ok(ip) = host.trim_matches(['[', ']']).parse::<IpAddr>()
            {
                denied.push((canonical(ip), u.port_or_known_default()));
            }
        }
        Ok(Self { denied, allow })
    }

    fn check(&self, address: IpAddr, port: u16) -> Result<IpAddr> {
        let address = canonical(address);
        let broadcast = matches!(address, IpAddr::V4(v4) if v4.is_broadcast());
        if address.is_unspecified() || address.is_multicast() || address.is_loopback() || broadcast
        {
            bail!("`{address}` is not a single reachable host");
        }
        if port == 0 {
            bail!("`{address}` needs a port");
        }
        if !is_private(address) {
            bail!("`{address}` is not a private or tailnet address");
        }
        if self.allow {
            return Ok(address);
        }
        if is_link_local(address) {
            bail!("`{address}` is link-local; pass allowControlPlane to grant it");
        }
        let denied = self
            .denied
            .iter()
            .any(|(a, p)| *a == address && p.is_none_or(|p| p == port));
        if denied {
            bail!("`{address}:{port}` is orca control plane; pass allowControlPlane to grant it");
        }
        Ok(address)
    }
}

fn canonical(ip: IpAddr) -> IpAddr {
    ip.to_canonical()
}

fn is_private(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            let [a, b, ..] = v4.octets();
            v4.is_private() || v4.is_link_local() || (a == 100 && (64..128).contains(&b))
        }
        IpAddr::V6(v6) => {
            let first = v6.segments()[0];
            (first & 0xfe00) == 0xfc00 || (first & 0xffc0) == 0xfe80
        }
    }
}

fn is_link_local(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => v4.is_link_local(),
        IpAddr::V6(v6) => (v6.segments()[0] & 0xffc0) == 0xfe80,
    }
}

fn provider_of(instance: &str) -> &str {
    crate::service_instance::split_key(instance).map_or(instance, |(p, _)| p)
}

#[derive(Debug, PartialEq, Eq)]
struct Ingress {
    hostname: String,
    port: u16,
}

fn backends_of<'a>(routes: impl IntoIterator<Item = &'a Route>) -> Vec<(IpAddr, u16)> {
    routes
        .into_iter()
        .filter(|r| r.enabled && BACKEND_KINDS.contains(&r.kind.as_str()))
        .filter_map(|r| Some((r.value.parse().ok()?, r.port?)))
        .collect()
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
        if r.value.parse::<IpAddr>().is_ok() {
            bail!(
                "service `{service}` ingress `{}` is an address, not a hostname",
                r.value
            );
        }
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
            "service `{service}` has no backend route and no ingress: register a `lan_v4` route with a port on one of its instances"
        );
    }
    Ok(out)
}

async fn addresses_of(hostname: &str, port: u16) -> Result<Vec<IpAddr>> {
    let found: BTreeSet<IpAddr> = tokio::net::lookup_host((hostname, port))
        .await
        .map_err(|e| anyhow!("resolve ingress `{hostname}`: {e}"))?
        .map(|a| canonical(a.ip()))
        .collect();
    if found.is_empty() {
        bail!("ingress `{hostname}` resolved to no address");
    }
    Ok(found.into_iter().collect())
}

/// The addresses each other service answers on: its address routes and what
/// its ingress hostnames resolve to.
async fn other_services(
    service: &str,
    rows: &[crate::service_instance::EndpointRow],
) -> Vec<(String, IpAddr)> {
    let mut out = Vec::new();
    for row in rows.iter().filter(|r| provider_of(&r.name) != service) {
        let owner = provider_of(&row.name).to_string();
        for r in row.routes.enabled() {
            match r.value.parse::<IpAddr>() {
                Ok(ip) => out.push((owner.clone(), canonical(ip))),
                Err(_) if r.kind == INGRESS_KIND => {
                    for ip in addresses_of(&r.value, r.port.unwrap_or(443))
                        .await
                        .unwrap_or_default()
                    {
                        out.push((owner.clone(), ip));
                    }
                }
                Err(_) => {}
            }
        }
    }
    out
}

fn shared_with(address: IpAddr, others: &[(String, IpAddr)]) -> Option<&str> {
    others
        .iter()
        .find(|(_, a)| *a == address)
        .map(|(owner, _)| owner.as_str())
}

fn push(out: &mut Vec<AccessTarget>, t: AccessTarget) {
    if !out
        .iter()
        .any(|o| o.address == t.address && o.port == t.port && o.protocol == t.protocol)
    {
        out.push(t);
    }
}

/// A service grant reaches its backend routes when it has any. Otherwise it
/// reaches its ingress, refused when that address also serves another
/// service: a network rule there would grant them all.
async fn targets_of_service(
    out: &mut Vec<AccessTarget>,
    service: &str,
    all: &[crate::service_instance::EndpointRow],
    cp: &ControlPlane,
) -> Result<()> {
    let own: Vec<&crate::service_instance::EndpointRow> = all
        .iter()
        .filter(|r| provider_of(&r.name) == service)
        .collect();
    if own.is_empty() {
        bail!("service `{service}` has no registered instance");
    }
    let routes = || own.iter().flat_map(|r| r.routes.iter());
    let backends = backends_of(routes());
    if !backends.is_empty() {
        for (address, port) in backends {
            let address = cp
                .check(address, port)
                .map_err(|e| anyhow!("service `{service}`: {e}"))?;
            push(
                out,
                AccessTarget {
                    grant: service.to_string(),
                    address,
                    port,
                    protocol: Protocol::Tcp,
                    hostname: None,
                },
            );
        }
        return Ok(());
    }
    let ingress = ingress_of(service, routes())?;
    let others = other_services(service, all).await;
    for ing in ingress {
        for address in addresses_of(&ing.hostname, ing.port).await? {
            let address = cp
                .check(address, ing.port)
                .map_err(|e| anyhow!("service `{service}`: {e}"))?;
            if let Some(owner) = shared_with(address, &others) {
                bail!(
                    "service `{service}` ingress `{}` resolves to {address}, which also serves `{owner}`; a shared ingress cannot be granted per service. Register a backend route for `{service}`",
                    ing.hostname
                );
            }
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

pub async fn resolve_targets(
    grants: &[AccessGrant],
    cp: &ControlPlane,
) -> Result<Vec<AccessTarget>> {
    let mut out = Vec::new();
    let needs_services = grants
        .iter()
        .any(|g| matches!(g, AccessGrant::Service { .. }));
    let all = if needs_services {
        crate::service_instance::enabled_instances()?
    } else {
        Vec::new()
    };
    for g in grants {
        match g {
            AccessGrant::Service { name } => targets_of_service(&mut out, name, &all, cp).await?,
            AccessGrant::Host {
                address,
                port,
                protocol,
            } => {
                let address = cp.check(*address, *port)?;
                push(
                    &mut out,
                    AccessTarget {
                        grant: address.to_string(),
                        address,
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

/// A provider login is an email-shaped identity. `:` and `*` would let it act
/// as a selector in a provider's rules rather than one user.
pub fn check_login(login: &str) -> Result<()> {
    let ok = login.contains('@')
        && !login.contains([':', '*'])
        && !login.chars().any(char::is_whitespace);
    if !ok {
        bail!("not a usable network login: it must contain '@' and no ':', '*' or spaces");
    }
    Ok(())
}

/// The user as the provider sees them: email from the user record, and the
/// login recorded for this provider, else that email. A deleted user is still
/// revocable through the recorded login.
fn principal_for(user_id: &Id, provider: &str) -> Result<(Principal, Option<NetworkEnrollment>)> {
    let (user, stored) = db::pool::Db::process().read(|c| {
        Ok((
            identities::users::find_by_id(c, user_id.as_str())?,
            db::network_enrollments::get(c, user_id.as_str(), provider)?,
        ))
    })?;
    let email = user.as_ref().and_then(|u| u.email.clone());
    let login = stored
        .as_ref()
        .and_then(|s| s.login.clone())
        .or_else(|| email.clone());
    if let Some(l) = &login {
        check_login(l)?;
    }
    let principal = Principal {
        id: user_id.clone(),
        display_name: user.map(|u| u.username).unwrap_or_default(),
        email,
        login,
    };
    Ok((principal, stored))
}

fn existing_user(user_id: &Id) -> Result<()> {
    let found = db::pool::Db::process()
        .read(|c| identities::users::find_by_id(c, user_id.as_str()))?
        .is_some();
    if !found {
        bail!("no orca user `{user_id}`");
    }
    Ok(())
}

fn record(user_id: &Id, provider: &str, enrollment: Option<NetworkEnrollment>) -> Result<()> {
    db::pool::Db::process().write(|c| match &enrollment {
        Some(e) => db::network_enrollments::put(
            c,
            user_id.as_str(),
            provider,
            e,
            &utils::time::now_rfc3339(),
        ),
        None => db::network_enrollments::delete(c, user_id.as_str(), provider).map(|_| ()),
    })
}

fn audit(
    by: &str,
    op: &str,
    provider: &str,
    user: &Id,
    allow_control_plane: bool,
    outcome: Result<&AccessChange, &anyhow::Error>,
) {
    match outcome {
        Ok(c) => tracing::info!(
            target: "audit",
            caller = %by,
            op,
            provider,
            user = %user,
            allow_control_plane,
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
            user = %user,
            allow_control_plane,
            error = %format!("{e:#}"),
            "network access refused"
        ),
    }
}

pub async fn provision(
    by: &str,
    provider: &str,
    user_id: &Id,
    invite_id: Id,
    grants: &[AccessGrant],
    allow_control_plane: bool,
    dry_run: bool,
) -> Result<Enrollment> {
    let out = async {
        existing_user(user_id)?;
        let p = na::provider_named(provider)?;
        let (principal, _) = principal_for(user_id, provider)?;
        let targets = resolve_targets(grants, &ControlPlane::load(allow_control_plane)?).await?;
        let login = principal.login.clone();
        let enrollment = p
            .provision_user(ProvisionReq {
                principal,
                invite_id,
                targets,
                dry_run,
            })
            .await?;
        if !dry_run {
            record(
                user_id,
                provider,
                Some(NetworkEnrollment {
                    login,
                    enrollment_ref: enrollment.enrollment_ref.clone(),
                }),
            )?;
        }
        Ok(enrollment)
    }
    .await;
    audit(
        by,
        "provision",
        provider,
        user_id,
        allow_control_plane,
        out.as_ref().map(|e| &e.access),
    );
    out
}

pub async fn apply(
    by: &str,
    provider: &str,
    user_id: &Id,
    grants: &[AccessGrant],
    allow_control_plane: bool,
    dry_run: bool,
) -> Result<AccessChange> {
    let out = async {
        existing_user(user_id)?;
        let p = na::provider_named(provider)?;
        let (principal, _) = principal_for(user_id, provider)?;
        let targets = resolve_targets(grants, &ControlPlane::load(allow_control_plane)?).await?;
        p.apply_grants(ApplyReq {
            principal,
            targets,
            dry_run,
        })
        .await
    }
    .await;
    audit(
        by,
        "apply",
        provider,
        user_id,
        allow_control_plane,
        out.as_ref(),
    );
    out
}

/// Revoke with whatever was recorded at provisioning. With nothing recorded
/// the provider still removes what it finds, and the report says what could
/// not be reached.
pub async fn revoke(by: &str, provider: &str, user_id: &Id, dry_run: bool) -> Result<RevokeReport> {
    let out = async {
        let p = na::provider_named(provider)?;
        let (principal, stored) = principal_for(user_id, provider)?;
        let mut report = p
            .revoke_user(RevokeReq {
                principal,
                enrollment_ref: stored.as_ref().and_then(|s| s.enrollment_ref.clone()),
                dry_run,
            })
            .await?;
        if stored.is_none() {
            report.errors.push(format!(
                "no enrollment recorded for this user on `{provider}`; a pending invitation could not be withdrawn"
            ));
        }
        if !dry_run && report.errors.is_empty() {
            record(user_id, provider, None)?;
        }
        Ok(report)
    }
    .await;
    audit(
        by,
        "revoke",
        provider,
        user_id,
        false,
        out.as_ref().map(|r| &r.access),
    );
    out
}

/// Invitations not accepted within this window are withdrawn.
pub const INVITE_TTL: std::time::Duration = std::time::Duration::from_secs(48 * 3600);

fn expired(updated_at: &str, now: &Timestamp) -> bool {
    Timestamp::parse_rfc3339(updated_at)
        .is_ok_and(|t| now.unix_seconds() - t.unix_seconds() >= INVITE_TTL.as_secs() as i64)
}

/// Withdraw every recorded invitation older than [`INVITE_TTL`] on the
/// providers loaded here; the login stays recorded for revoke.
pub async fn expire_invites() -> Result<()> {
    let now = utils::time::now();
    let pending = db::pool::Db::process().read(db::network_enrollments::pending)?;
    for (user_id, provider, stored, updated_at) in pending {
        if !expired(&updated_at, &now) {
            continue;
        }
        let (Ok(p), Some(enrollment_ref)) = (na::provider_named(&provider), stored.enrollment_ref)
        else {
            continue;
        };
        let user: Id = match user_id.parse() {
            Ok(id) => id,
            Err(_) => continue,
        };
        match p.withdraw_invite(WithdrawReq { enrollment_ref }).await {
            Ok(w) => {
                record(
                    &user,
                    &provider,
                    Some(NetworkEnrollment {
                        login: stored.login,
                        enrollment_ref: None,
                    }),
                )?;
                tracing::info!(target: "audit", caller = "orca", op = "expire_invite", provider, user = %user, was_pending = w.was_pending, "network access");
            }
            Err(e) => {
                tracing::warn!(target: "audit", caller = "orca", op = "expire_invite", provider, user = %user, error = %format!("{e:#}"), "network access refused")
            }
        }
    }
    Ok(())
}

pub async fn devices(provider: &str, user_id: &Id) -> Result<DeviceList> {
    let (principal, _) = principal_for(user_id, provider)?;
    na::provider_named(provider)?.list_devices(principal).await
}

fn verified_caller(ctx: &contract::ToolCtx) -> Result<String> {
    ctx.verified_caller()
        .map(|c| c.username.clone())
        .filter(|u| !u.is_empty())
        .ok_or_else(|| anyhow!("network access writes need a verified caller"))
}

fn parse_grant(s: &str) -> std::result::Result<AccessGrant, String> {
    serde_json::from_str(s).map_err(|e| e.to_string())
}

#[derive(clap::Args, Serialize, Deserialize, JsonSchema, Debug)]
#[serde(rename_all = "camelCase")]
pub struct NetworkAccessCreateArgs {
    /// The provider plugin, e.g. `tailscale`.
    #[arg(long)]
    #[serde(default)]
    pub provider: String,
    /// The orca user; their email and provider login come from their record.
    #[arg(long)]
    pub user_id: Id,
    /// The orca invite this enrollment belongs to.
    #[arg(long)]
    pub invite_id: Id,
    /// One grant per flag, as JSON: `{"kind":"service","name":"sonarr"}` or
    /// `{"kind":"host","address":"10.0.0.53","port":53,"protocol":"udp"}`.
    #[arg(long = "grant", value_parser = parse_grant)]
    #[serde(default)]
    pub grants: Vec<AccessGrant>,
    /// Allow targets on orca's control plane: the gateway, orca listeners,
    /// hypervisor APIs and link-local addresses.
    #[arg(long)]
    #[serde(default)]
    pub allow_control_plane: bool,
}

#[derive(clap::Args, Serialize, Deserialize, JsonSchema, Debug)]
#[serde(rename_all = "camelCase")]
pub struct NetworkAccessUpdateArgs {
    /// The provider plugin, e.g. `tailscale`.
    #[arg(long)]
    #[serde(default)]
    pub provider: String,
    /// The orca user; their email and provider login come from their record.
    #[arg(long)]
    pub user_id: Id,
    /// The complete grant set; anything not listed is removed. One per flag, as
    /// JSON (see `network.access.create`).
    #[arg(long = "grant", value_parser = parse_grant)]
    #[serde(default)]
    pub grants: Vec<AccessGrant>,
    /// Allow targets on orca's control plane: the gateway, orca listeners,
    /// hypervisor APIs and link-local addresses.
    #[arg(long)]
    #[serde(default)]
    pub allow_control_plane: bool,
}

#[derive(clap::Args, Serialize, Deserialize, JsonSchema, Debug)]
#[serde(rename_all = "camelCase")]
pub struct NetworkAccessUserArgs {
    /// The provider plugin, e.g. `tailscale`.
    #[arg(long)]
    #[serde(default)]
    pub provider: String,
    /// The orca user.
    #[arg(long)]
    pub user_id: Id,
}

/// [MUTATES STATE] Enroll a user on the provider's network with reach to only
/// their grants: writes their access rule, then sends the provider's
/// invitation. Returns the join link and steps for the user.
#[orca_tool(
    domain = "network.access",
    verb = "create",
    role = "admin",
    risk = "high",
    data_mutation = false
)]
async fn network_access_create(
    args: NetworkAccessCreateArgs,
    ctx: &contract::ToolCtx,
) -> Result<Enrollment> {
    let by = verified_caller(ctx)?;
    provision(
        &by,
        &args.provider,
        &args.user_id,
        args.invite_id,
        &args.grants,
        args.allow_control_plane,
        ctx.dry_run(),
    )
    .await
}

/// [MUTATES STATE] Replace a user's network grants: their rule then allows
/// exactly these targets and nothing else.
#[orca_tool(
    domain = "network.access",
    verb = "update",
    role = "admin",
    risk = "high",
    data_mutation = false
)]
async fn network_access_update(
    args: NetworkAccessUpdateArgs,
    ctx: &contract::ToolCtx,
) -> Result<AccessChange> {
    let by = verified_caller(ctx)?;
    apply(
        &by,
        &args.provider,
        &args.user_id,
        &args.grants,
        args.allow_control_plane,
        ctx.dry_run(),
    )
    .await
}

/// [MUTATES STATE] Revoke a user's network access: removes their rule, their
/// devices and any pending invitation, and reports any step that failed.
#[orca_tool(
    domain = "network.access",
    verb = "delete",
    role = "admin",
    risk = "high",
    data_mutation = false
)]
async fn network_access_delete(
    args: NetworkAccessUserArgs,
    ctx: &contract::ToolCtx,
) -> Result<RevokeReport> {
    let by = verified_caller(ctx)?;
    revoke(&by, &args.provider, &args.user_id, ctx.dry_run()).await
}

/// The devices a user has on the provider's network.
#[orca_tool(domain = "network.access.device", verb = "list", role = "admin")]
async fn network_access_device_list(
    args: NetworkAccessUserArgs,
    _ctx: &contract::ToolCtx,
) -> Result<DeviceList> {
    devices(&args.provider, &args.user_id).await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn route(kind: &str, scheme: &str, value: &str, port: Option<u16>) -> Route {
        Route::new(kind, scheme, value, port)
    }

    fn open() -> ControlPlane {
        ControlPlane::default()
    }

    #[test]
    fn ingress_is_the_enabled_fqdn_hostnames_with_scheme_default_ports() {
        let mut off = route("fqdn", "https", "old.example.com", None);
        off.enabled = false;
        let routes = [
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
    fn an_ingress_route_holding_an_address_is_refused() {
        let routes = [route("fqdn", "https", "10.0.0.16", None)];
        let err = ingress_of("sonarr", &routes).unwrap_err().to_string();
        assert!(err.contains("not a hostname"), "{err}");
        assert!(ingress_of("x", &[route("fqdn", "ws", "x.example.com", None)]).is_err());
        assert!(ingress_of("x", &[]).is_err());
    }

    #[test]
    fn backends_are_lan_address_routes_with_ports() {
        let routes = [
            route("lan_v4", "http", "10.0.0.20", Some(8989)),
            route("lan_v4", "http", "10.0.0.21", None),
            route("lan_v4", "http", "sonarr.lan", Some(8989)),
            route("fqdn", "https", "sonarr.example.com", None),
        ];
        assert_eq!(
            backends_of(&routes),
            vec![("10.0.0.20".parse().unwrap(), 8989)]
        );
    }

    #[test]
    fn a_shared_ingress_names_the_other_service() {
        let others = vec![("radarr".to_string(), "10.0.0.16".parse().unwrap())];
        assert_eq!(
            shared_with("10.0.0.16".parse().unwrap(), &others),
            Some("radarr")
        );
        assert_eq!(shared_with("10.0.0.17".parse().unwrap(), &others), None);
    }

    #[test]
    fn only_private_and_tailnet_addresses_pass() {
        let cp = open();
        for ok in ["10.0.0.5", "100.64.0.7", "fd00::9"] {
            assert!(cp.check(ok.parse().unwrap(), 443).is_ok(), "{ok}");
        }
        for ok in [Ipv4Addr::new(172, 16, 1, 1), Ipv4Addr::new(192, 168, 1, 1)] {
            assert!(cp.check(ok.into(), 443).is_ok(), "{ok}");
        }
        for bad in [
            "8.8.8.8",
            "100.128.0.1",
            "2001:db8::1",
            "0.0.0.0",
            "::",
            "127.0.0.1",
            "255.255.255.255",
            "224.0.0.1",
        ] {
            assert!(cp.check(bad.parse().unwrap(), 443).is_err(), "{bad}");
        }
        assert!(cp.check("10.0.0.5".parse().unwrap(), 0).is_err());
    }

    #[test]
    fn ipv4_mapped_addresses_are_checked_as_ipv4() {
        let cp = open();
        assert_eq!(
            cp.check("::ffff:10.0.0.5".parse().unwrap(), 443).unwrap(),
            "10.0.0.5".parse::<IpAddr>().unwrap()
        );
        assert!(cp.check("::ffff:127.0.0.1".parse().unwrap(), 443).is_err());
        assert!(cp.check("::ffff:8.8.8.8".parse().unwrap(), 443).is_err());
    }

    #[test]
    fn the_control_plane_needs_an_explicit_override() {
        let cp = ControlPlane {
            denied: vec![
                (QUAD100[0], None),
                ("10.0.0.1".parse().unwrap(), None),
                ("10.0.0.10".parse().unwrap(), Some(12000)),
                ("10.0.0.30".parse().unwrap(), Some(8006)),
            ],
            allow: false,
        };
        for (addr, port) in [
            ("10.0.0.1", 443),
            ("10.0.0.10", 12000),
            ("::ffff:10.0.0.10", 12000),
            ("10.0.0.30", 8006),
            ("fe80::1", 80),
        ] {
            let err = cp
                .check(addr.parse().unwrap(), port)
                .unwrap_err()
                .to_string();
            assert!(err.contains("allowControlPlane"), "{addr}:{port}: {err}");
        }
        for (addr, port) in [
            (QUAD100[0], 53),
            (Ipv4Addr::new(169, 254, 169, 254).into(), 80),
        ] {
            let err = cp.check(addr, port).unwrap_err().to_string();
            assert!(err.contains("allowControlPlane"), "{addr}:{port}: {err}");
        }
        assert!(cp.check("10.0.0.10".parse().unwrap(), 8989).is_ok());
        let allowed = ControlPlane { allow: true, ..cp };
        assert!(allowed.check("10.0.0.1".parse().unwrap(), 443).is_ok());
        assert!(
            allowed
                .check(Ipv4Addr::new(169, 254, 169, 254).into(), 80)
                .is_ok()
        );
    }

    #[tokio::test]
    async fn host_grants_are_checked_and_deduped() {
        let grants = vec![
            AccessGrant::Host {
                address: "10.0.0.53".parse().unwrap(),
                port: 53,
                protocol: Protocol::Udp,
            },
            AccessGrant::Host {
                address: "::ffff:10.0.0.53".parse().unwrap(),
                port: 53,
                protocol: Protocol::Udp,
            },
            AccessGrant::Host {
                address: "10.0.0.53".parse().unwrap(),
                port: 53,
                protocol: Protocol::Tcp,
            },
        ];
        let t = resolve_targets(&grants, &open()).await.unwrap();
        assert_eq!(t.len(), 2);
        assert_eq!(t[0].grant, "10.0.0.53");
        assert_eq!(t[1].protocol, Protocol::Tcp);
        let public = [AccessGrant::Host {
            address: "8.8.8.8".parse().unwrap(),
            port: 53,
            protocol: Protocol::Udp,
        }];
        assert!(resolve_targets(&public, &open()).await.is_err());
    }

    #[test]
    fn logins_must_be_one_email_shaped_identity() {
        for ok in ["alice@example.com", "alice@github", "a.b+c@passkey"] {
            assert!(check_login(ok).is_ok(), "{ok}");
        }
        for bad in [
            "alice",
            "*@example.com",
            "user:*@example.com",
            "tag:x@y",
            "a b@c",
            "",
        ] {
            assert!(check_login(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn invites_expire_after_the_ttl() {
        let now = Timestamp::parse_rfc3339("2026-12-10T00:00:00Z").unwrap();
        assert!(expired("2026-12-07T23:59:59Z", &now));
        assert!(expired("2026-12-08T00:00:00Z", &now));
        assert!(!expired("2026-12-08T00:00:01Z", &now));
        assert!(!expired("not a time", &now));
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
