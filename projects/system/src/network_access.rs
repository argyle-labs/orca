//! `network.access.*`: put an orca user on a provider's private network with
//! reach to exactly their granted services and hosts. A provider only ever
//! receives concrete, checked [`AccessTarget`]s and resolvers, and a
//! [`Principal`] built from the user record. Every write is admin-only, high
//! risk and audited, whether it arrives as a tool call, the invite flow
//! calling [`provision`], or the background reconcile and expiry passes.

use std::collections::BTreeSet;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use anyhow::{Result, anyhow, bail};
use contract::network_access::{
    self as na, AccessChange, AccessGrant, AccessTarget, ApplyReq, DeviceList, Enrollment,
    Principal, Protocol, ProvisionReq, RevokeReport, RevokeReq, WithdrawReq,
};
use db::network_enrollments::{Enrolled, NetworkEnrollment};
use derive::orca_tool;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use utils::id::Id;
use utils::route::Route;
use utils::time::Timestamp;

use crate::service_instance::EndpointRow;

const INGRESS_KIND: &str = "fqdn";
const BACKEND_KINDS: &[&str] = &["lan_v4", "lan_v6"];
/// Providers whose instances are reverse proxies: an address they answer on
/// fronts every service behind them.
const PROXY_PROVIDERS: &[&str] = &["caddy"];
const DNS_PORT: u16 = 53;
/// Tailscale's in-tunnel DNS and control addresses.
const QUAD100: &[IpAddr] = &[
    IpAddr::V4(Ipv4Addr::new(100, 100, 100, 100)),
    IpAddr::V6(Ipv6Addr::new(0xfd7a, 0x115c, 0xa1e0, 0, 0, 0, 0, 0x53)),
];
const GATEWAY_ENV: &[&str] = &["ORCA_ROUTER_GUARD_IP", "ORCA_DNS_EXPECTED_NAMESERVER"];

/// Addresses no grant may reach without `allow_control_plane`: the gateway,
/// mesh members and hypervisors, on every port.
#[derive(Debug, Default)]
pub struct ControlPlane {
    denied: BTreeSet<IpAddr>,
    allow: bool,
}

/// The gateway is what a grant must never reach, so not knowing it refuses
/// unless the caller has opted into control-plane targets anyway.
fn known_gateways(found: Vec<IpAddr>, allow: bool) -> Result<Vec<IpAddr>> {
    if found.is_empty() && !allow {
        bail!(
            "this host's default gateway is unknown, so grants cannot be checked against it; pass allowControlPlane to grant anyway"
        );
    }
    Ok(found)
}

async fn host_addresses(host: &str) -> Result<Vec<IpAddr>> {
    let host = host.trim_matches(['[', ']']);
    if let Ok(ip) = host.parse::<IpAddr>() {
        return Ok(vec![canonical(ip)]);
    }
    addresses_of(host, 0).await
}

impl ControlPlane {
    pub async fn load(allow: bool) -> Result<Self> {
        let mut gateways: Vec<IpAddr> = utils::default_route::default_gateway_v4()
            .map(IpAddr::V4)
            .into_iter()
            .collect();
        for var in GATEWAY_ENV {
            if let Some(ip) = std::env::var(var).ok().and_then(|v| v.trim().parse().ok()) {
                gateways.push(ip);
            }
        }
        let mut denied: BTreeSet<IpAddr> = QUAD100.iter().copied().collect();
        denied.extend(known_gateways(gateways, allow)?.into_iter().map(canonical));
        let mut hosts = Vec::new();
        for peer in db::pool::Db::process().read(db::mesh::list_peer_summaries)? {
            hosts.extend(peer.routes.enabled().map(|r| r.value.clone()));
        }
        for t in plugin_toolkit::deploy_target::targets() {
            let endpoint = t.endpoint();
            let u = url::Url::parse(&endpoint)
                .map_err(|e| anyhow!("deploy target endpoint `{endpoint}`: {e}"))?;
            hosts.extend(u.host_str().map(str::to_string));
        }
        for host in hosts {
            match host_addresses(&host).await {
                Ok(found) => denied.extend(found),
                Err(e) if !allow => {
                    bail!("cannot resolve control-plane host `{host}` to exclude it: {e:#}")
                }
                Err(_) => {}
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
        if self.denied.contains(&address) {
            bail!("`{address}` is orca control plane; pass allowControlPlane to grant it");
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

fn ingress_port(r: &Route) -> Option<u16> {
    r.port.or(match r.scheme.as_deref() {
        Some("https") => Some(443),
        Some("http") => Some(80),
        _ => None,
    })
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
        let Some(port) = ingress_port(r) else {
            bail!(
                "service `{service}` ingress `{}` has no port, and scheme {:?} has no default",
                r.value,
                r.scheme
            );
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
        .map_err(|e| anyhow!("resolve `{hostname}`: {e}"))?
        .map(|a| canonical(a.ip()))
        .collect();
    if found.is_empty() {
        bail!("`{hostname}` resolved to no address");
    }
    Ok(found.into_iter().collect())
}

/// Where another service answers. `port: None` claims every port.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Claim {
    owner: String,
    address: IpAddr,
    port: Option<u16>,
}

/// Every address any other instance answers on, disabled ones included: a
/// grant there would reach them too. A hostname that does not resolve could
/// be anywhere, so it refuses the grant.
async fn other_services(service: &str, rows: &[EndpointRow]) -> Result<Vec<Claim>> {
    let mut out = Vec::new();
    for row in rows.iter().filter(|r| provider_of(&r.name) != service) {
        let owner = provider_of(&row.name).to_string();
        for r in row.routes.iter() {
            let port = if r.kind == INGRESS_KIND {
                ingress_port(r)
            } else {
                r.port
            };
            let addresses = match r.value.parse::<IpAddr>() {
                Ok(ip) => vec![canonical(ip)],
                Err(_) => addresses_of(&r.value, port.unwrap_or(0))
                    .await
                    .map_err(|e| {
                        anyhow!("cannot tell whether `{owner}` shares an address with `{service}`: {e:#}")
                    })?,
            };
            out.extend(addresses.into_iter().map(|address| Claim {
                owner: owner.clone(),
                address,
                port,
            }));
        }
    }
    Ok(out)
}

/// The other service reachable at `address`, on `port` when given, else on
/// any port.
fn shared_with(address: IpAddr, port: Option<u16>, others: &[Claim]) -> Option<&str> {
    others
        .iter()
        .find(|c| {
            c.address == address
                && match (port, c.port) {
                    (Some(p), Some(q)) => p == q,
                    _ => true,
                }
        })
        .map(|c| c.owner.as_str())
}

fn refuse_shared_ingress(
    service: &str,
    hostname: &str,
    address: IpAddr,
    others: &[Claim],
) -> Result<()> {
    let proxy = others
        .iter()
        .find(|c| c.address == address && PROXY_PROVIDERS.contains(&c.owner.as_str()));
    if let Some(c) = proxy {
        bail!(
            "service `{service}` ingress `{hostname}` resolves to {address}, the `{}` reverse proxy, which fronts every service behind it. Register a backend route for `{service}`",
            c.owner
        );
    }
    if let Some(owner) = shared_with(address, None, others) {
        bail!(
            "service `{service}` ingress `{hostname}` resolves to {address}, which also serves `{owner}`; a shared ingress cannot be granted per service. Register a backend route for `{service}`"
        );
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

/// A service grant reaches its backend routes when it has any, else its
/// ingress. Either is refused where another service also answers, and an
/// ingress is refused outright on a reverse proxy's address.
async fn targets_of_service(
    out: &mut Vec<AccessTarget>,
    service: &str,
    all: &[EndpointRow],
    cp: &ControlPlane,
) -> Result<()> {
    let own: Vec<&EndpointRow> = all
        .iter()
        .filter(|r| r.enabled && provider_of(&r.name) == service)
        .collect();
    if own.is_empty() {
        bail!("service `{service}` has no enabled instance");
    }
    let others = other_services(service, all).await?;
    let routes = || own.iter().flat_map(|r| r.routes.iter());
    let backends = backends_of(routes());
    if !backends.is_empty() {
        for (address, port) in backends {
            let address = cp
                .check(address, port)
                .map_err(|e| anyhow!("service `{service}`: {e}"))?;
            if let Some(owner) = shared_with(address, Some(port), &others) {
                bail!("service `{service}` backend {address}:{port} also serves `{owner}`");
            }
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
    for ing in ingress_of(service, routes())? {
        for address in addresses_of(&ing.hostname, ing.port).await? {
            let address = cp
                .check(address, ing.port)
                .map_err(|e| anyhow!("service `{service}`: {e}"))?;
            refuse_shared_ingress(service, &ing.hostname, address, &others)?;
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
        crate::service_instance::all_instances()?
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

/// The provider's DNS resolvers its clients will be granted, each checked
/// like any other target.
async fn checked_resolvers(
    p: &dyn na::NetworkAccessProvider,
    cp: &ControlPlane,
) -> Result<Vec<IpAddr>> {
    let mut out = BTreeSet::new();
    for r in p.dns_resolvers().await?.resolvers {
        out.insert(
            cp.check(r, DNS_PORT)
                .map_err(|e| anyhow!("DNS resolver: {e}"))?,
        );
    }
    Ok(out.into_iter().collect())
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

fn save(user_id: &Id, provider: &str, e: &NetworkEnrollment) -> Result<()> {
    db::pool::Db::process().write(|c| {
        db::network_enrollments::put(
            c,
            user_id.as_str(),
            provider,
            e,
            &utils::time::now_rfc3339(),
        )
    })
}

fn forget(user_id: &Id, provider: &str) -> Result<()> {
    db::pool::Db::process()
        .write(|c| {
            db::network_enrollments::clear(
                c,
                user_id.as_str(),
                provider,
                &utils::time::now_rfc3339(),
            )
        })
        .map(|_| ())
}

fn grants_json(grants: &[AccessGrant]) -> Result<String> {
    Ok(serde_json::to_string(grants)?)
}

fn audit(
    by: &str,
    op: &str,
    provider: &str,
    user: &str,
    overrides: &[&str],
    outcome: Result<&AccessChange, &anyhow::Error>,
) {
    let overrides = overrides.join(",");
    match outcome {
        Ok(c) => tracing::info!(
            target: "audit",
            caller = %by,
            op,
            provider,
            user,
            overrides,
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
            user,
            overrides,
            error = %format!("{e:#}"),
            "network access refused"
        ),
    }
}

fn control_plane_override(allow: bool) -> &'static [&'static str] {
    if allow { &["allowControlPlane"] } else { &[] }
}

/// The checked targets and resolvers for `grants`.
async fn checked(
    p: &dyn na::NetworkAccessProvider,
    grants: &[AccessGrant],
    allow_control_plane: bool,
) -> Result<(Vec<AccessTarget>, Vec<IpAddr>)> {
    let cp = ControlPlane::load(allow_control_plane).await?;
    Ok((
        resolve_targets(grants, &cp).await?,
        checked_resolvers(p, &cp).await?,
    ))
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
        let (targets, resolvers) = checked(p.as_ref(), grants, allow_control_plane).await?;
        let login = principal.login.clone();
        let enrollment = p
            .provision_user(ProvisionReq {
                principal,
                invite_id,
                targets,
                resolvers,
                dry_run,
            })
            .await?;
        if !dry_run {
            save(
                user_id,
                provider,
                &NetworkEnrollment {
                    login,
                    enrollment_ref: enrollment.enrollment_ref.clone(),
                    grants: grants_json(grants)?,
                    allow_control_plane,
                },
            )?;
        }
        Ok(enrollment)
    }
    .await;
    audit(
        by,
        "provision",
        provider,
        user_id.as_str(),
        control_plane_override(allow_control_plane),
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
        let (principal, stored) = principal_for(user_id, provider)?;
        let (targets, resolvers) = checked(p.as_ref(), grants, allow_control_plane).await?;
        let login = principal.login.clone();
        let change = p
            .apply_grants(ApplyReq {
                principal,
                targets,
                resolvers,
                dry_run,
            })
            .await?;
        if !dry_run {
            save(
                user_id,
                provider,
                &NetworkEnrollment {
                    login,
                    enrollment_ref: stored.and_then(|s| s.enrollment_ref),
                    grants: grants_json(grants)?,
                    allow_control_plane,
                },
            )?;
        }
        Ok(change)
    }
    .await;
    audit(
        by,
        "apply",
        provider,
        user_id.as_str(),
        control_plane_override(allow_control_plane),
        out.as_ref(),
    );
    out
}

#[derive(Debug, Clone, Copy, Default)]
pub struct RevokeOverrides {
    pub allow_privileged_role: bool,
    pub remove_tagged_devices: bool,
}

impl RevokeOverrides {
    fn names(self) -> Vec<&'static str> {
        [
            (self.allow_privileged_role, "allowPrivilegedRole"),
            (self.remove_tagged_devices, "removeTaggedDevices"),
        ]
        .into_iter()
        .filter_map(|(on, name)| on.then_some(name))
        .collect()
    }
}

/// Revoke with whatever was recorded at provisioning. With nothing recorded
/// the provider still removes what it finds, and the report says what could
/// not be reached.
pub async fn revoke(
    by: &str,
    provider: &str,
    user_id: &Id,
    overrides: RevokeOverrides,
    dry_run: bool,
) -> Result<RevokeReport> {
    let out = async {
        let p = na::provider_named(provider)?;
        let (principal, stored) = principal_for(user_id, provider)?;
        let mut report = p
            .revoke_user(RevokeReq {
                principal,
                enrollment_ref: stored.as_ref().and_then(|s| s.enrollment_ref.clone()),
                allow_privileged_role: overrides.allow_privileged_role,
                remove_tagged_devices: overrides.remove_tagged_devices,
                dry_run,
            })
            .await?;
        if stored.is_none() {
            report.errors.push(format!(
                "no enrollment recorded for this user on `{provider}`; a pending invitation could not be withdrawn"
            ));
        }
        if !dry_run && report.errors.is_empty() {
            forget(user_id, provider)?;
        }
        Ok(report)
    }
    .await;
    audit(
        by,
        "revoke",
        provider,
        user_id.as_str(),
        &overrides.names(),
        out.as_ref().map(|r| &r.access),
    );
    out
}

/// Invitations not accepted within this window are withdrawn.
pub const INVITE_TTL: std::time::Duration = std::time::Duration::from_secs(48 * 3600);

/// A timestamp that cannot be read is treated as expired.
fn expired(updated_at: &str, now: &Timestamp) -> bool {
    !Timestamp::parse_rfc3339(updated_at)
        .is_ok_and(|t| now.unix_seconds() - t.unix_seconds() < INVITE_TTL.as_secs() as i64)
}

fn enrolled_user(e: &Enrolled) -> Result<Id> {
    e.user_id
        .parse()
        .map_err(|err| anyhow!("enrollment user id `{}`: {err}", e.user_id))
}

/// Withdraw every invitation older than [`INVITE_TTL`] on the providers
/// loaded here. One never accepted also loses its rule and group, and its
/// enrollment is dropped; an accepted one keeps both.
pub async fn expire_invites() -> Result<()> {
    let now = utils::time::now();
    let enrolled = db::pool::Db::process().read(db::network_enrollments::active)?;
    for e in enrolled
        .into_iter()
        .filter(|e| e.enrollment.enrollment_ref.is_some() && expired(&e.updated_at, &now))
    {
        let Ok(p) = na::provider_named(&e.provider) else {
            continue;
        };
        let out = expire_one(p.as_ref(), &e).await;
        audit(
            "orca",
            "expire_invite",
            &e.provider,
            &e.user_id,
            &[],
            out.as_ref(),
        );
    }
    Ok(())
}

async fn expire_one(p: &dyn na::NetworkAccessProvider, e: &Enrolled) -> Result<AccessChange> {
    let user = enrolled_user(e)?;
    let enrollment_ref = e.enrollment.enrollment_ref.clone().unwrap_or_default();
    let withdrawn = p.withdraw_invite(WithdrawReq { enrollment_ref }).await?;
    if !withdrawn.was_pending {
        save(
            &user,
            &e.provider,
            &NetworkEnrollment {
                enrollment_ref: None,
                ..e.enrollment.clone()
            },
        )?;
        return Ok(AccessChange::default());
    }
    let (principal, _) = principal_for(&user, &e.provider)?;
    let change = p
        .apply_grants(ApplyReq {
            principal,
            targets: vec![],
            resolvers: vec![],
            dry_run: false,
        })
        .await?;
    forget(&user, &e.provider)?;
    Ok(change)
}

/// Re-resolve every enrollment's grants on the providers loaded here and
/// re-apply them, so a moved ingress or backend never keeps a stale address.
/// Grants that no longer pass the checks withdraw the user's access.
pub async fn reconcile_grants() -> Result<()> {
    let enrolled = db::pool::Db::process().read(db::network_enrollments::active)?;
    for e in enrolled {
        let Ok(p) = na::provider_named(&e.provider) else {
            continue;
        };
        let out = reconcile_one(p.as_ref(), &e).await;
        if out.as_ref().is_ok_and(|c| !c.changed) {
            continue;
        }
        audit(
            "orca",
            "reconcile",
            &e.provider,
            &e.user_id,
            control_plane_override(e.enrollment.allow_control_plane),
            out.as_ref(),
        );
    }
    Ok(())
}

async fn reconcile_one(p: &dyn na::NetworkAccessProvider, e: &Enrolled) -> Result<AccessChange> {
    let user = enrolled_user(e)?;
    let (principal, _) = principal_for(&user, &e.provider)?;
    let resolved = async {
        let grants: Vec<AccessGrant> = serde_json::from_str(&e.enrollment.grants)?;
        checked(p, &grants, e.enrollment.allow_control_plane).await
    }
    .await;
    let (targets, resolvers) = resolved.unwrap_or_else(|err| {
        tracing::warn!(
            target: "audit",
            caller = "orca",
            op = "reconcile",
            provider = %e.provider,
            user = %e.user_id,
            error = %format!("{err:#}"),
            "network access grants no longer resolve; withdrawing them"
        );
        (vec![], vec![])
    });
    p.apply_grants(ApplyReq {
        principal,
        targets,
        resolvers,
        dry_run: false,
    })
    .await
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
pub struct NetworkAccessDeleteArgs {
    /// The provider plugin, e.g. `tailscale`.
    #[arg(long)]
    #[serde(default)]
    pub provider: String,
    /// The orca user.
    #[arg(long)]
    pub user_id: Id,
    /// Revoke even when the user's login holds an admin role on the provider.
    #[arg(long)]
    #[serde(default)]
    pub allow_privileged_role: bool,
    /// Also remove the user's tagged devices, which may be shared infrastructure.
    #[arg(long)]
    #[serde(default)]
    pub remove_tagged_devices: bool,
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
/// untagged devices and any pending invitation, and reports any step that
/// failed. Refused for provider admins unless `allowPrivilegedRole`.
#[orca_tool(
    domain = "network.access",
    verb = "delete",
    role = "admin",
    risk = "high",
    data_mutation = false
)]
async fn network_access_delete(
    args: NetworkAccessDeleteArgs,
    ctx: &contract::ToolCtx,
) -> Result<RevokeReport> {
    let by = verified_caller(ctx)?;
    let overrides = RevokeOverrides {
        allow_privileged_role: args.allow_privileged_role,
        remove_tagged_devices: args.remove_tagged_devices,
    };
    revoke(&by, &args.provider, &args.user_id, overrides, ctx.dry_run()).await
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

    fn claim(owner: &str, address: &str, port: Option<u16>) -> Claim {
        Claim {
            owner: owner.into(),
            address: address.parse().unwrap(),
            port,
        }
    }

    fn row(name: &str, enabled: bool, routes: Vec<Route>) -> EndpointRow {
        EndpointRow {
            name: name.into(),
            host: String::new(),
            runtime: String::new(),
            method: String::new(),
            routes: routes.into(),
            enabled,
        }
    }

    #[test]
    fn a_shared_address_names_the_other_service() {
        let others = vec![
            claim("radarr", "10.0.0.16", Some(443)),
            claim("lidarr", "10.0.0.17", None),
        ];
        let at = |a: &str, p| shared_with(a.parse().unwrap(), p, &others);
        assert_eq!(at("10.0.0.16", None), Some("radarr"));
        assert_eq!(at("10.0.0.16", Some(443)), Some("radarr"));
        assert_eq!(at("10.0.0.16", Some(8989)), None);
        assert_eq!(at("10.0.0.17", Some(8686)), Some("lidarr"));
        assert_eq!(at("10.0.0.18", None), None);
    }

    #[tokio::test]
    async fn other_services_include_disabled_instances_and_refuse_unresolvable_hosts() {
        let rows = vec![
            row(
                "sonarr/main",
                true,
                vec![route("lan_v4", "http", "10.0.0.20", Some(8989))],
            ),
            row(
                "radarr/main",
                false,
                vec![route("lan_v4", "http", "10.0.0.20", Some(7878))],
            ),
        ];
        assert_eq!(
            other_services("sonarr", &rows).await.unwrap(),
            vec![claim("radarr", "10.0.0.20", Some(7878))]
        );
        let unresolvable = vec![row(
            "radarr/main",
            true,
            vec![route("fqdn", "https", "radarr.invalid", None)],
        )];
        let err = other_services("sonarr", &unresolvable)
            .await
            .unwrap_err()
            .to_string();
        assert!(err.contains("radarr"), "{err}");
    }

    #[tokio::test]
    async fn a_backend_shared_with_another_service_is_refused() {
        let rows = vec![
            row(
                "sonarr/main",
                true,
                vec![route("lan_v4", "http", "10.0.0.20", Some(8989))],
            ),
            row(
                "radarr/old",
                false,
                vec![route("lan_v4", "http", "10.0.0.20", Some(8989))],
            ),
        ];
        let mut out = vec![];
        let err = targets_of_service(&mut out, "sonarr", &rows, &open())
            .await
            .unwrap_err()
            .to_string();
        assert!(err.contains("also serves `radarr`"), "{err}");
        let apart = vec![
            rows[0].clone(),
            row(
                "radarr/old",
                false,
                vec![route("lan_v4", "http", "10.0.0.20", Some(7878))],
            ),
        ];
        targets_of_service(&mut out, "sonarr", &apart, &open())
            .await
            .unwrap();
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].port, 8989);
    }

    #[test]
    fn an_ingress_on_a_reverse_proxy_or_another_service_is_refused() {
        let others = vec![
            claim("caddy", "10.0.0.2", Some(8443)),
            claim("radarr", "10.0.0.16", Some(443)),
        ];
        let at = |a: &str| {
            refuse_shared_ingress("sonarr", "sonarr.example.com", a.parse().unwrap(), &others)
        };
        let err = at("10.0.0.2").unwrap_err().to_string();
        assert!(err.contains("`caddy` reverse proxy"), "{err}");
        let err = at("10.0.0.16").unwrap_err().to_string();
        assert!(err.contains("also serves `radarr`"), "{err}");
        assert!(at("10.0.0.3").is_ok());
    }

    #[tokio::test]
    async fn a_disabled_instance_grants_nothing() {
        let rows = vec![row(
            "sonarr/main",
            false,
            vec![route("lan_v4", "http", "10.0.0.20", Some(8989))],
        )];
        let err = targets_of_service(&mut vec![], "sonarr", &rows, &open())
            .await
            .unwrap_err()
            .to_string();
        assert!(err.contains("no enabled instance"), "{err}");
    }

    #[test]
    fn an_unknown_gateway_refuses_without_the_override() {
        let err = known_gateways(vec![], false).unwrap_err().to_string();
        assert!(err.contains("allowControlPlane"), "{err}");
        assert!(known_gateways(vec![], true).unwrap().is_empty());
        let gw: IpAddr = "10.0.0.1".parse().unwrap();
        assert_eq!(known_gateways(vec![gw], false).unwrap(), vec![gw]);
    }

    #[tokio::test]
    async fn control_plane_hosts_resolve_by_name_or_literal() {
        assert_eq!(
            host_addresses("[fd00::9]").await.unwrap(),
            vec!["fd00::9".parse::<IpAddr>().unwrap()]
        );
        assert!(
            host_addresses("localhost")
                .await
                .unwrap()
                .iter()
                .all(|a| a.is_loopback())
        );
        assert!(host_addresses("peer.invalid").await.is_err());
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
            denied: [
                QUAD100[0],
                "10.0.0.1".parse().unwrap(),
                "10.0.0.10".parse().unwrap(),
            ]
            .into_iter()
            .collect(),
            allow: false,
        };
        for (addr, port) in [
            ("10.0.0.1", 443),
            ("10.0.0.10", 12000),
            ("10.0.0.10", 8989),
            ("::ffff:10.0.0.10", 22),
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
        assert!(cp.check("10.0.0.11".parse().unwrap(), 8989).is_ok());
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
        assert!(expired("not a time", &now));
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
