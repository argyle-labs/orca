//! `network.access.*`: put an orca user on a provider's private network with
//! reach to exactly their granted services and hosts. A provider only ever
//! receives concrete, checked [`AccessTarget`]s and resolvers, and a
//! [`Principal`] built from the user record. Every write is admin-only, high
//! risk and audited, whether it arrives as a tool call, the invite flow
//! calling [`provision`], or the background reconcile and expiry passes.
//!
//! People are shared onto registered networks (tailnets, headscale servers,
//! WireGuard interfaces), each served by a provider plugin; one call fans out
//! over any number of them. Each (user, network) enrollment is owned by the
//! member that provisioned it: only the owner holds its grants and calls the
//! provider for it, and every write routes there. Writes for one enrollment
//! run one at a time.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::sync::{Arc, LazyLock};

use anyhow::{Context, Result, anyhow, bail};
use contract::network_access::{
    self as na, AccessChange, AccessGrant, AccessTarget, ApplyReq, DeviceList, DevicesReq,
    Enrollment, IssueDeviceReq, IssuedDevice, Network, NetworkAccessProvider, NetworkReq,
    Principal, Protocol, ProvisionReq, ResolverList, RevokeReport, RevokeReq, WithdrawReq,
};
use db::network_enrollments::{Enrolled, Grants, NetworkEnrollment};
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

/// A refusal no retry can change: the grant overlaps the control plane or
/// another service. Anything else (a lookup, the database, the provider) may
/// pass next time.
#[derive(Debug)]
struct Refused(String);

impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Refused {}

fn refuse(msg: impl Into<String>) -> anyhow::Error {
    anyhow::Error::new(Refused(msg.into()))
}

fn is_refusal(e: &anyhow::Error) -> bool {
    e.downcast_ref::<Refused>().is_some()
}

fn within(prefix: &str, e: anyhow::Error) -> anyhow::Error {
    if is_refusal(&e) {
        refuse(format!("{prefix}: {e}"))
    } else {
        anyhow!("{prefix}: {e:#}")
    }
}

/// Addresses no grant may reach without `allow_control_plane`: the gateways,
/// this host, mesh members and hypervisors, on every port.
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

/// Gateways named in the environment. One set to something that is not an
/// address is a misconfiguration, never silently skipped.
fn env_gateways(vars: &[(&str, Option<String>)]) -> Result<Vec<IpAddr>> {
    let mut out = Vec::new();
    for (var, value) in vars {
        let Some(v) = value.as_deref().map(str::trim).filter(|v| !v.is_empty()) else {
            continue;
        };
        out.push(
            v.parse()
                .map_err(|_| anyhow!("{var}=`{v}` is not an address; fix or unset it"))?,
        );
    }
    Ok(out)
}

async fn host_addresses(host: &str) -> Result<Vec<IpAddr>> {
    let host = host.trim_matches(['[', ']']);
    if let Ok(ip) = host.parse::<IpAddr>() {
        return Ok(vec![canonical(ip)]);
    }
    addresses_of(host, 0).await
}

fn own_addresses() -> Result<Vec<IpAddr>> {
    Ok(db::pool::Db::process()
        .read(db::host_addressing::list_host_addressing)?
        .iter()
        .filter_map(|r| r.value.trim_matches(['[', ']']).parse().ok())
        .map(canonical)
        .collect())
}

impl ControlPlane {
    pub async fn load(allow: bool) -> Result<Self> {
        let mut gateways = utils::default_route::default_gateways();
        let vars: Vec<(&str, Option<String>)> = GATEWAY_ENV
            .iter()
            .map(|v| (*v, std::env::var(v).ok()))
            .collect();
        gateways.extend(env_gateways(&vars)?);
        let mut denied: BTreeSet<IpAddr> = QUAD100.iter().copied().collect();
        denied.extend(known_gateways(gateways, allow)?.into_iter().map(canonical));
        denied.extend(own_addresses()?);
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
            return Err(refuse(format!(
                "`{address}` is not a single reachable host"
            )));
        }
        if port == 0 {
            return Err(refuse(format!("`{address}` needs a port")));
        }
        if !is_private(address) {
            return Err(refuse(format!(
                "`{address}` is not a private or tailnet address"
            )));
        }
        if self.allow {
            return Ok(address);
        }
        if is_link_local(address) {
            return Err(refuse(format!(
                "`{address}` is link-local; pass allowControlPlane to grant it"
            )));
        }
        if self.denied.contains(&address) {
            return Err(refuse(format!(
                "`{address}` is orca control plane; pass allowControlPlane to grant it"
            )));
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
            return Err(refuse(format!(
                "service `{service}` ingress `{}` is an address, not a hostname",
                r.value
            )));
        }
        let Some(port) = ingress_port(r) else {
            return Err(refuse(format!(
                "service `{service}` ingress `{}` has no port, and scheme {:?} has no default",
                r.value, r.scheme
            )));
        };
        out.push(Ingress {
            hostname: r.value.clone(),
            port,
        });
    }
    if out.is_empty() {
        return Err(refuse(format!(
            "service `{service}` has no backend route and no ingress: register a `lan_v4` route with a port on one of its instances"
        )));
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
/// be anywhere, so it fails the grant until it does.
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
        return Err(refuse(format!(
            "service `{service}` ingress `{hostname}` resolves to {address}, the `{}` reverse proxy, which fronts every service behind it. Register a backend route for `{service}`",
            c.owner
        )));
    }
    if let Some(owner) = shared_with(address, None, others) {
        return Err(refuse(format!(
            "service `{service}` ingress `{hostname}` resolves to {address}, which also serves `{owner}`; a shared ingress cannot be granted per service. Register a backend route for `{service}`"
        )));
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
    service: &str,
    all: &[EndpointRow],
    cp: &ControlPlane,
) -> Result<Vec<AccessTarget>> {
    let own: Vec<&EndpointRow> = all
        .iter()
        .filter(|r| r.enabled && provider_of(&r.name) == service)
        .collect();
    if own.is_empty() {
        return Err(refuse(format!(
            "service `{service}` has no enabled instance"
        )));
    }
    let mut out = Vec::new();
    let routes = || own.iter().flat_map(|r| r.routes.iter());
    let backends = backends_of(routes());
    let ingress = if backends.is_empty() {
        ingress_of(service, routes())?
    } else {
        Vec::new()
    };
    let others = other_services(service, all).await?;
    for (address, port) in backends {
        let address = cp
            .check(address, port)
            .map_err(|e| within(&format!("service `{service}`"), e))?;
        if let Some(owner) = shared_with(address, Some(port), &others) {
            return Err(refuse(format!(
                "service `{service}` backend {address}:{port} also serves `{owner}`"
            )));
        }
        push(
            &mut out,
            AccessTarget {
                grant: service.to_string(),
                address,
                port,
                protocol: Protocol::Tcp,
                hostname: None,
            },
        );
    }
    for ing in ingress {
        for address in addresses_of(&ing.hostname, ing.port).await? {
            let address = cp
                .check(address, ing.port)
                .map_err(|e| within(&format!("service `{service}`"), e))?;
            refuse_shared_ingress(service, &ing.hostname, address, &others)?;
            push(
                &mut out,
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
    Ok(out)
}

async fn targets_of_grant(
    g: &AccessGrant,
    all: &[EndpointRow],
    cp: &ControlPlane,
) -> Result<Vec<AccessTarget>> {
    match g {
        AccessGrant::Service { name } => targets_of_service(name, all, cp).await,
        AccessGrant::Host {
            address,
            port,
            protocol,
        } => {
            let address = cp.check(*address, *port)?;
            Ok(vec![AccessTarget {
                grant: address.to_string(),
                address,
                port: *port,
                protocol: *protocol,
                hostname: None,
            }])
        }
    }
}

fn grant_label(g: &AccessGrant) -> String {
    match g {
        AccessGrant::Service { name } => name.clone(),
        AccessGrant::Host {
            address,
            port,
            protocol,
        } => format!("{address}:{port}/{}", protocol.as_str()),
    }
}

/// Each grant's targets, or why the grant is refused. Errors that may pass on
/// retry fail the whole call.
async fn targets_per_grant(
    grants: &[AccessGrant],
    cp: &ControlPlane,
) -> Result<Vec<(String, Result<Vec<AccessTarget>>)>> {
    let needs_services = grants
        .iter()
        .any(|g| matches!(g, AccessGrant::Service { .. }));
    let all = if needs_services {
        crate::service_instance::all_instances()?
    } else {
        Vec::new()
    };
    let mut out = Vec::new();
    for g in grants {
        let label = grant_label(g);
        match targets_of_grant(g, &all, cp).await {
            Err(e) if !is_refusal(&e) => return Err(within(&format!("grant `{label}`"), e)),
            r => out.push((label, r)),
        }
    }
    Ok(out)
}

fn covers(domain: &str, host: &str) -> bool {
    let d = domain.trim_end_matches('.').to_ascii_lowercase();
    host == d || host.ends_with(&format!(".{d}"))
}

/// The resolvers `targets`' hostnames need: those of each split-DNS domain
/// covering them that pass the control-plane check. A refused resolver is
/// dropped; a hostname left with none refuses the grant. Hostnames no split
/// domain covers need none.
fn resolvers_for(
    targets: &[AccessTarget],
    dns: &ResolverList,
    cp: &ControlPlane,
) -> Result<Vec<IpAddr>> {
    let mut out = Vec::new();
    for host in targets.iter().filter_map(|t| t.hostname.as_deref()) {
        let host = host.trim_end_matches('.').to_ascii_lowercase();
        let covering: Vec<IpAddr> = dns
            .domains
            .iter()
            .filter(|d| covers(&d.domain, &host))
            .flat_map(|d| d.resolvers.iter().copied())
            .collect();
        if covering.is_empty() {
            continue;
        }
        let passing: Vec<IpAddr> = covering
            .into_iter()
            .filter_map(|r| cp.check(r, DNS_PORT).ok())
            .collect();
        if passing.is_empty() {
            return Err(refuse(format!(
                "every split-DNS resolver for `{host}` is orca control plane or not private"
            )));
        }
        out.extend(passing);
    }
    Ok(out)
}

/// What core will hand the provider: the targets and resolvers of every grant
/// that passed, and why each other grant was refused.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Resolved {
    pub targets: Vec<AccessTarget>,
    pub resolvers: Vec<IpAddr>,
    pub refused: Vec<String>,
}

fn assemble(
    per_grant: Vec<(String, Result<Vec<AccessTarget>>)>,
    dns: &ResolverList,
    cp: &ControlPlane,
) -> Resolved {
    let mut out = Resolved::default();
    let mut resolvers = BTreeSet::new();
    for (label, targets) in per_grant {
        match targets.and_then(|t| Ok((resolvers_for(&t, dns, cp)?, t))) {
            Ok((rs, ts)) => {
                resolvers.extend(rs);
                for t in ts {
                    push(&mut out.targets, t);
                }
            }
            Err(e) => out.refused.push(format!("grant `{label}`: {e}")),
        }
    }
    out.resolvers = resolvers.into_iter().collect();
    out
}

/// A registered network and the provider plugin serving it, loaded here.
pub struct Served {
    pub network: Network,
    pub provider: Arc<dyn NetworkAccessProvider>,
}

fn network_row(id: &str) -> Result<db::access_networks::AccessNetwork> {
    db::pool::Db::process()
        .read(|c| db::access_networks::get(c, id))?
        .ok_or_else(|| anyhow!("no network `{id}` is registered"))
}

fn network_of(row: &db::access_networks::AccessNetwork) -> Result<Network> {
    Ok(Network {
        id: row
            .id
            .parse()
            .map_err(|e| anyhow!("network id `{}`: {e}", row.id))?,
        name: row.name.clone(),
        settings: serde_json::from_str(&row.settings)
            .with_context(|| format!("network `{}` settings", row.name))?,
    })
}

fn served(network_id: &str) -> Result<Served> {
    let row = network_row(network_id)?;
    Ok(Served {
        network: network_of(&row)?,
        provider: na::provider_named(&row.provider)?,
    })
}

/// Resolve `grants` against the current routes, control plane and the
/// network's split DNS. Refused grants are reported in [`Resolved::refused`];
/// an error means the answer could change on retry.
pub async fn resolve(
    s: &Served,
    grants: &[AccessGrant],
    allow_control_plane: bool,
) -> Result<Resolved> {
    let cp = ControlPlane::load(allow_control_plane).await?;
    let per_grant = targets_per_grant(grants, &cp).await?;
    let needs_dns = per_grant
        .iter()
        .filter_map(|(_, r)| r.as_ref().ok())
        .flatten()
        .any(|t| t.hostname.is_some());
    let dns = if needs_dns {
        s.provider
            .dns_resolvers(NetworkReq {
                network: s.network.clone(),
            })
            .await
            .context("read the network's split DNS")?
    } else {
        ResolverList::default()
    };
    Ok(assemble(per_grant, &dns, &cp))
}

/// For a caller: every grant must pass.
async fn resolve_all(
    s: &Served,
    grants: &[AccessGrant],
    allow_control_plane: bool,
) -> Result<(Vec<AccessTarget>, Vec<IpAddr>)> {
    let r = resolve(s, grants, allow_control_plane).await?;
    if !r.refused.is_empty() {
        bail!("{}", r.refused.join("; "));
    }
    Ok((r.targets, r.resolvers))
}

/// A network login is an email-shaped identity. `:` and `*` would let it act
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

/// The user as the network sees them: email from the user record, and the
/// login recorded on this network, else that email. A deleted user is still
/// revocable through the recorded login.
fn principal_for(user_id: &Id, network_id: &str) -> Result<(Principal, Option<NetworkEnrollment>)> {
    let (user, stored) = db::pool::Db::process().read(|c| {
        Ok((
            identities::users::find_by_id(c, user_id.as_str())?,
            db::network_enrollments::get(c, user_id.as_str(), network_id)?,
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

fn local_member() -> Result<String> {
    crate::host_identity::try_machine_id()
        .map(|id| id.to_string())
        .ok_or_else(|| anyhow!("this system has no id: host identity was not initialized"))
}

fn stored_row(user_id: &str, network_id: &str) -> Result<Option<Enrolled>> {
    db::pool::Db::process().read(|c| db::network_enrollments::row(c, user_id, network_id))
}

/// The member that owns an enrollment, when it is not `local`.
fn elsewhere<'a>(owner: Option<&'a str>, local: &str) -> Option<&'a str> {
    owner.filter(|o| *o != local)
}

fn active_owner(user_id: &str, network_id: &str) -> Result<Option<String>> {
    Ok(stored_row(user_id, network_id)?
        .filter(|r| r.active)
        .map(|r| r.enrollment.owner_member))
}

/// The last recorded owner, tombstone included: ownership never moves, so a
/// revoked enrollment is enrolled again on the member that owned it.
fn recorded_owner(user_id: &str, network_id: &str) -> Result<Option<String>> {
    Ok(stored_row(user_id, network_id)?.map(|r| r.enrollment.owner_member))
}

/// Where a call for this enrollment runs: `None` for here, else its owner. A
/// call already forwarded once is never forwarded again, and never makes this
/// member an owner it was not.
fn next_hop<'a>(owner: Option<&'a str>, local: &str, forwarded: bool) -> Result<Option<&'a str>> {
    match elsewhere(owner, local) {
        Some(o) if forwarded => {
            bail!("forwarded here, but member `{o}` owns this enrollment; refusing a second hop")
        }
        Some(o) => Ok(Some(o)),
        None if forwarded && owner.is_none() => {
            bail!(
                "forwarded here, but this member holds no such enrollment; refusing to take it over"
            )
        }
        None => Ok(None),
    }
}

/// The owner a call must be forwarded to. Its row was accepted only from that
/// member, which must still be in the mesh.
fn forward_target(user_id: &Id, network_id: &Id, forwarded: bool) -> Result<Option<String>> {
    let owner = recorded_owner(user_id.as_str(), network_id.as_str())?;
    let local = local_member()?;
    let Some(o) = next_hop(owner.as_deref(), &local, forwarded)? else {
        return Ok(None);
    };
    if !db::pool::Db::process().read(|c| db::mesh::is_active_member(c, o))? {
        bail!(
            "member `{o}` owns this enrollment but is not an active mesh member; it must rejoin first"
        );
    }
    Ok(Some(o.to_string()))
}

/// Refuse to act here on an enrollment another member owns.
fn owned_here(user_id: &Id, network_id: &str, local: &str) -> Result<()> {
    let owner = recorded_owner(user_id.as_str(), network_id)?;
    if let Some(owner) = elsewhere(owner.as_deref(), local) {
        bail!("this enrollment is owned by member `{owner}`; route the call there");
    }
    Ok(())
}

static LOCKS: LazyLock<std::sync::Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>> =
    LazyLock::new(Default::default);

/// The one lock every write for this (user, network) holds while it reads
/// the enrollment, calls the provider and records the outcome.
fn lock_for(user_id: &str, network_id: &str) -> Arc<tokio::sync::Mutex<()>> {
    LOCKS
        .lock()
        .expect("network access locks poisoned")
        .entry(format!("{user_id}/{network_id}"))
        .or_default()
        .clone()
}

/// A background pass listed `listed` before taking the lock; it may act only
/// if the enrollment is still active and unchanged.
fn still_current(listed: &Enrolled, fresh: Option<&Enrolled>) -> bool {
    listed.active && fresh == Some(listed)
}

fn save(user_id: &Id, network_id: &str, e: &NetworkEnrollment, g: Option<&Grants>) -> Result<()> {
    db::pool::Db::process().write(|c| {
        db::network_enrollments::put(
            c,
            user_id.as_str(),
            network_id,
            e,
            &utils::time::now_rfc3339(),
        )?;
        if let Some(g) = g {
            db::network_enrollments::put_grants(c, user_id.as_str(), network_id, g)?;
        }
        Ok(())
    })
}

fn forget(user_id: &Id, network_id: &str) -> Result<()> {
    db::pool::Db::process()
        .write(|c| {
            db::network_enrollments::clear(
                c,
                user_id.as_str(),
                network_id,
                &utils::time::now_rfc3339(),
            )
        })
        .map(|_| ())
}

fn grants_of(grants: &[AccessGrant], allow_control_plane: bool) -> Result<Grants> {
    Ok(Grants {
        grants: serde_json::to_string(grants)?,
        allow_control_plane,
    })
}

fn audit(
    by: &str,
    op: &str,
    network: &str,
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
            network,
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
            network,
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

/// Enroll the user on one network from this member, which becomes the
/// enrollment's owner.
pub async fn provision(
    by: &str,
    network_id: &Id,
    user_id: &Id,
    invite_id: Id,
    grants: &[AccessGrant],
    allow_control_plane: bool,
    dry_run: bool,
) -> Result<Enrollment> {
    let net = network_id.as_str();
    let lock = lock_for(user_id.as_str(), net);
    let _held = lock.lock().await;
    let out = async {
        existing_user(user_id)?;
        let local = local_member()?;
        owned_here(user_id, net, &local)?;
        let s = served(net)?;
        let (principal, _) = principal_for(user_id, net)?;
        let (targets, resolvers) = resolve_all(&s, grants, allow_control_plane).await?;
        let login = principal.login.clone();
        if !dry_run {
            save(
                user_id,
                net,
                &NetworkEnrollment {
                    owner_member: local.clone(),
                    login: login.clone(),
                    enrollment_ref: None,
                    invited_at: None,
                    pending: true,
                },
                Some(&grants_of(grants, allow_control_plane)?),
            )?;
        }
        let enrollment = s
            .provider
            .provision_user(ProvisionReq {
                network: s.network.clone(),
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
                net,
                &NetworkEnrollment {
                    owner_member: local,
                    login,
                    enrollment_ref: enrollment.enrollment_ref.clone(),
                    invited_at: Some(utils::time::now_rfc3339()),
                    pending: false,
                },
                Some(&grants_of(grants, allow_control_plane)?),
            )?;
        }
        Ok(enrollment)
    }
    .await;
    audit(
        by,
        "provision",
        net,
        user_id.as_str(),
        control_plane_override(allow_control_plane),
        out.as_ref().map(|e| &e.access),
    );
    out
}

pub async fn apply(
    by: &str,
    network_id: &Id,
    user_id: &Id,
    grants: &[AccessGrant],
    allow_control_plane: bool,
    dry_run: bool,
) -> Result<AccessChange> {
    let net = network_id.as_str();
    let lock = lock_for(user_id.as_str(), net);
    let _held = lock.lock().await;
    let out = async {
        existing_user(user_id)?;
        let local = local_member()?;
        owned_here(user_id, net, &local)?;
        let s = served(net)?;
        let (principal, stored) = principal_for(user_id, net)?;
        let (targets, resolvers) = resolve_all(&s, grants, allow_control_plane).await?;
        let login = principal.login.clone();
        let change = s
            .provider
            .apply_grants(ApplyReq {
                network: s.network.clone(),
                principal,
                targets,
                resolvers,
                dry_run,
            })
            .await?;
        if !dry_run {
            save(
                user_id,
                net,
                &NetworkEnrollment {
                    owner_member: local,
                    login,
                    ..stored.unwrap_or_default()
                },
                Some(&grants_of(grants, allow_control_plane)?),
            )?;
        }
        Ok(change)
    }
    .await;
    audit(
        by,
        "apply",
        net,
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
    network_id: &Id,
    user_id: &Id,
    overrides: RevokeOverrides,
    dry_run: bool,
) -> Result<RevokeReport> {
    let net = network_id.as_str();
    let lock = lock_for(user_id.as_str(), net);
    let _held = lock.lock().await;
    let out = async {
        owned_here(user_id, net, &local_member()?)?;
        let s = served(net)?;
        let (principal, stored) = principal_for(user_id, net)?;
        let mut report = s
            .provider
            .revoke_user(RevokeReq {
                network: s.network.clone(),
                principal,
                enrollment_ref: stored.as_ref().and_then(|s| s.enrollment_ref.clone()),
                allow_privileged_role: overrides.allow_privileged_role,
                remove_tagged_devices: overrides.remove_tagged_devices,
                dry_run,
            })
            .await?;
        if stored.is_none() {
            report.errors.push(format!(
                "no enrollment recorded for this user on `{}`; a pending invitation could not be withdrawn",
                s.network.name
            ));
        }
        if !dry_run && report.errors.is_empty() {
            forget(user_id, net)?;
        }
        Ok(report)
    }
    .await;
    audit(
        by,
        "revoke",
        net,
        user_id.as_str(),
        &overrides.names(),
        out.as_ref().map(|r| &r.access),
    );
    out
}

/// Add a device for a user enrolled on a network whose devices are issued.
pub async fn issue_device(
    by: &str,
    network_id: &Id,
    user_id: &Id,
    device_name: &str,
    public_key: Option<String>,
    dry_run: bool,
) -> Result<IssuedDevice> {
    let net = network_id.as_str();
    let lock = lock_for(user_id.as_str(), net);
    let _held = lock.lock().await;
    let out = async {
        owned_here(user_id, net, &local_member()?)?;
        if active_owner(user_id.as_str(), net)?.is_none() {
            bail!("the user is not enrolled on this network");
        }
        let s = served(net)?;
        let (principal, _) = principal_for(user_id, net)?;
        s.provider
            .issue_device(IssueDeviceReq {
                network: s.network.clone(),
                principal,
                device_name: device_name.to_string(),
                public_key,
                dry_run,
            })
            .await
    }
    .await;
    let change = AccessChange {
        dry_run,
        changed: out.is_ok() && !dry_run,
        ..AccessChange::default()
    };
    audit(
        by,
        "issue_device",
        net,
        user_id.as_str(),
        &[],
        out.as_ref().map(|_| &change),
    );
    out
}

/// Invitations not accepted within this window are withdrawn.
pub const INVITE_TTL: std::time::Duration = std::time::Duration::from_secs(48 * 3600);

/// A missing or unreadable invitation time is treated as expired.
fn expired(invited_at: Option<&str>, now: &Timestamp) -> bool {
    invited_at
        .and_then(|t| Timestamp::parse_rfc3339(t).ok())
        .is_none_or(|t| now.unix_seconds() - t.unix_seconds() >= INVITE_TTL.as_secs() as i64)
}

fn enrolled_user(e: &Enrolled) -> Result<Id> {
    e.user_id
        .parse()
        .map_err(|err| anyhow!("enrollment user id `{}`: {err}", e.user_id))
}

fn owned_active() -> Result<Vec<Enrolled>> {
    let local = local_member()?;
    db::pool::Db::process().read(|c| db::network_enrollments::active_owned_by(c, &local))
}

/// Run `work` under the enrollment's lock if it is still as listed.
async fn while_current<F, Fut>(listed: &Enrolled, work: F) -> Option<Result<AccessChange>>
where
    F: FnOnce() -> Fut,
    Fut: std::future::Future<Output = Result<AccessChange>>,
{
    let lock = lock_for(&listed.user_id, &listed.network_id);
    let _held = lock.lock().await;
    match stored_row(&listed.user_id, &listed.network_id) {
        Ok(fresh) if still_current(listed, fresh.as_ref()) => Some(work().await),
        Ok(_) => None,
        Err(e) => Some(Err(e)),
    }
}

/// An invitation older than [`INVITE_TTL`], or an enrollment whose provider
/// call never finished within it.
fn due(e: &Enrolled, now: &Timestamp) -> bool {
    (e.enrollment.enrollment_ref.is_some() && expired(e.enrollment.invited_at.as_deref(), now))
        || (e.enrollment.pending && expired(Some(&e.updated_at), now))
}

/// Withdraw every invitation this member owns that is older than
/// [`INVITE_TTL`]. One never accepted also loses its rule and group, and its
/// enrollment is dropped; an accepted one keeps both. A provisioning that
/// never finished is withdrawn the same way.
pub async fn expire_invites() -> Result<()> {
    let now = utils::time::now();
    for e in owned_active()?.into_iter().filter(|e| due(e, &now)) {
        let Ok(s) = served(&e.network_id) else {
            continue;
        };
        if let Some(out) = while_current(&e, || expire_one(&s, &e)).await {
            audit(
                "orca",
                "expire_invite",
                &e.network_id,
                &e.user_id,
                &[],
                out.as_ref(),
            );
        }
    }
    Ok(())
}

async fn expire_one(s: &Served, e: &Enrolled) -> Result<AccessChange> {
    let user = enrolled_user(e)?;
    let was_pending = match &e.enrollment.enrollment_ref {
        Some(r) => {
            s.provider
                .withdraw_invite(WithdrawReq {
                    network: s.network.clone(),
                    enrollment_ref: r.clone(),
                })
                .await?
                .was_pending
        }
        None => true,
    };
    if !was_pending {
        save(
            &user,
            &e.network_id,
            &NetworkEnrollment {
                enrollment_ref: None,
                ..e.enrollment.clone()
            },
            None,
        )?;
        return Ok(AccessChange::default());
    }
    let (principal, _) = principal_for(&user, &e.network_id)?;
    let change = s
        .provider
        .apply_grants(ApplyReq {
            network: s.network.clone(),
            principal,
            targets: vec![],
            resolvers: vec![],
            dry_run: false,
        })
        .await?;
    forget(&user, &e.network_id)?;
    Ok(change)
}

/// Re-resolve the grants of every enrollment this member owns and re-apply
/// them, so a moved ingress or backend never keeps a stale address. A grant
/// that is now refused is withdrawn; an error that may pass on retry leaves
/// the user's access as it is until the next pass.
pub async fn reconcile_grants() -> Result<()> {
    for e in owned_active()? {
        let Ok(s) = served(&e.network_id) else {
            continue;
        };
        let Some(out) = while_current(&e, || reconcile_one(&s, &e)).await else {
            continue;
        };
        if out.as_ref().is_ok_and(|c| !c.changed) {
            continue;
        }
        audit(
            "orca",
            "reconcile",
            &e.network_id,
            &e.user_id,
            &[],
            out.as_ref(),
        );
    }
    Ok(())
}

async fn reconcile_one(s: &Served, e: &Enrolled) -> Result<AccessChange> {
    let user = enrolled_user(e)?;
    let stored = db::pool::Db::process()
        .read(|c| db::network_enrollments::grants(c, &e.user_id, &e.network_id))?
        .unwrap_or_default();
    let grants: Vec<AccessGrant> = serde_json::from_str(&stored.grants)
        .with_context(|| format!("stored grants for user `{}` are unreadable", e.user_id))?;
    let resolved = resolve(s, &grants, stored.allow_control_plane).await?;
    if !resolved.refused.is_empty() {
        tracing::warn!(
            target: "audit",
            caller = "orca",
            op = "reconcile",
            network = %e.network_id,
            user = %e.user_id,
            refused = %resolved.refused.join("; "),
            "network access grants now refused; withdrawing them"
        );
    }
    let (principal, _) = principal_for(&user, &e.network_id)?;
    s.provider
        .apply_grants(ApplyReq {
            network: s.network.clone(),
            principal,
            targets: resolved.targets,
            resolvers: resolved.resolvers,
            dry_run: false,
        })
        .await
}

pub async fn devices(network_id: &Id, user_id: &Id) -> Result<DeviceList> {
    let s = served(network_id.as_str())?;
    let (principal, _) = principal_for(user_id, network_id.as_str())?;
    s.provider
        .list_devices(DevicesReq {
            network: s.network,
            principal,
        })
        .await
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

fn parse_setting(s: &str) -> std::result::Result<(String, String), String> {
    let (k, v) = s
        .split_once('=')
        .ok_or_else(|| format!("`{s}` is not key=value"))?;
    if k.trim().is_empty() {
        return Err(format!("`{s}` has no key"));
    }
    Ok((k.trim().to_string(), v.to_string()))
}

/// One network's part of a call that shared to several.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone)]
#[serde(rename_all = "camelCase")]
#[schemars(rename = "OnNetwork{T}")]
pub struct OnNetwork<T> {
    pub network: Id,
    pub status: Status,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub outcome: Option<T>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// `unknown`: the call was forwarded to the owning member and no answer came
/// back, so it may or may not have been applied there; check that member.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum Status {
    Done,
    Failed,
    Unknown,
}

#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone)]
#[serde(rename_all = "camelCase")]
#[schemars(rename = "PerNetwork{T}")]
pub struct PerNetwork<T> {
    pub networks: Vec<OnNetwork<T>>,
}

impl<T> PerNetwork<T> {
    fn one(network: &Id, out: Result<T>) -> OnNetwork<T> {
        match out {
            Ok(o) => OnNetwork {
                network: network.clone(),
                status: Status::Done,
                outcome: Some(o),
                error: None,
            },
            Err(e) => OnNetwork {
                network: network.clone(),
                status: Status::Failed,
                outcome: None,
                error: Some(format!("{e:#}")),
            },
        }
    }

    /// The owner's answer for `network`, or why there is none. An error the
    /// owner sent back failed; any other may have been applied there.
    fn forwarded(network: &Id, owner: &str, reply: Result<Self>) -> OnNetwork<T> {
        match reply {
            Ok(p) => p.networks.into_iter().next().unwrap_or_else(|| OnNetwork {
                network: network.clone(),
                status: Status::Unknown,
                outcome: None,
                error: Some(format!("member `{owner}` returned no result")),
            }),
            Err(e) if peer_answered(&e) => Self::one(network, Err(e)),
            Err(e) => OnNetwork {
                network: network.clone(),
                status: Status::Unknown,
                outcome: None,
                error: Some(format!(
                    "no answer from owning member `{owner}`: {e:#}. It may have been applied there; check the enrollment on that member"
                )),
            },
        }
    }
}

fn peer_answered(e: &anyhow::Error) -> bool {
    e.chain()
        .any(|c| c.is::<crate::mesh::PeerAnswered>() || c.is::<crate::mesh::refusal::PeerRefusal>())
}

fn distinct(networks: &[Id]) -> Result<Vec<Id>> {
    if networks.is_empty() {
        bail!("name at least one network");
    }
    let mut seen = BTreeSet::new();
    Ok(networks
        .iter()
        .filter(|n| seen.insert(n.as_str().to_string()))
        .cloned()
        .collect())
}

#[derive(clap::Args, Serialize, Deserialize, JsonSchema, Debug, Clone)]
#[serde(rename_all = "camelCase")]
pub struct NetworkAccessCreateArgs {
    /// The networks to share onto, one per flag; each is enrolled separately.
    #[arg(long = "network", required = true)]
    #[serde(default)]
    pub networks: Vec<Id>,
    /// The orca user; their email and network login come from their record.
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
    /// Allow targets on orca's control plane: gateways, orca members,
    /// hypervisors and link-local addresses.
    #[arg(long)]
    #[serde(default)]
    pub allow_control_plane: bool,
    /// Set on a call forwarded to the owning member, which never forwards it on.
    #[arg(skip)]
    #[serde(default)]
    pub forwarded: bool,
}

#[derive(clap::Args, Serialize, Deserialize, JsonSchema, Debug, Clone)]
#[serde(rename_all = "camelCase")]
pub struct NetworkAccessUpdateArgs {
    /// The networks whose grants to replace, one per flag.
    #[arg(long = "network", required = true)]
    #[serde(default)]
    pub networks: Vec<Id>,
    /// The orca user; their email and network login come from their record.
    #[arg(long)]
    pub user_id: Id,
    /// The complete grant set; anything not listed is removed. One per flag, as
    /// JSON (see `network.access.create`).
    #[arg(long = "grant", value_parser = parse_grant)]
    #[serde(default)]
    pub grants: Vec<AccessGrant>,
    /// Allow targets on orca's control plane: gateways, orca members,
    /// hypervisors and link-local addresses.
    #[arg(long)]
    #[serde(default)]
    pub allow_control_plane: bool,
    /// Set on a call forwarded to the owning member, which never forwards it on.
    #[arg(skip)]
    #[serde(default)]
    pub forwarded: bool,
}

#[derive(clap::Args, Serialize, Deserialize, JsonSchema, Debug, Clone)]
#[serde(rename_all = "camelCase")]
pub struct NetworkAccessDeleteArgs {
    /// The networks to remove the user from, one per flag.
    #[arg(long = "network", required = true)]
    #[serde(default)]
    pub networks: Vec<Id>,
    /// The orca user.
    #[arg(long)]
    pub user_id: Id,
    /// Revoke even when the user's login administers the network.
    #[arg(long)]
    #[serde(default)]
    pub allow_privileged_role: bool,
    /// Also remove the user's tagged devices, which may be shared infrastructure.
    #[arg(long)]
    #[serde(default)]
    pub remove_tagged_devices: bool,
    /// Set on a call forwarded to the owning member, which never forwards it on.
    #[arg(skip)]
    #[serde(default)]
    pub forwarded: bool,
}

#[derive(clap::Args, Serialize, Deserialize, JsonSchema, Debug)]
#[serde(rename_all = "camelCase")]
pub struct NetworkAccessUserArgs {
    /// The network.
    #[arg(long)]
    pub network_id: Id,
    /// The orca user.
    #[arg(long)]
    pub user_id: Id,
}

#[derive(clap::Args, Serialize, Deserialize, JsonSchema, Debug)]
#[serde(rename_all = "camelCase")]
pub struct NetworkAccessDeviceCreateArgs {
    /// The network.
    #[arg(long)]
    pub network_id: Id,
    /// The orca user, already enrolled on the network.
    #[arg(long)]
    pub user_id: Id,
    /// A name for the device.
    #[arg(long)]
    pub device_name: String,
    /// The device's own public key, when it generated one.
    #[arg(long)]
    #[serde(default)]
    pub public_key: Option<String>,
    /// Set on a call forwarded to the owning member, which never forwards it on.
    #[arg(skip)]
    #[serde(default)]
    pub forwarded: bool,
}

/// [MUTATES STATE] Share a user onto one or more networks with reach to only
/// their grants: on each, writes their access rule, then sends the network's
/// invitation. Each network runs on the member owning its enrollment, else
/// here, which then owns it. Networks are applied one by one and one failing
/// undoes none of the others; each reports `done`, `failed` or `unknown`.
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
) -> Result<PerNetwork<Enrollment>> {
    let mut networks = Vec::new();
    for net in distinct(&args.networks)? {
        let owner = match forward_target(&args.user_id, &net, args.forwarded) {
            Ok(o) => o,
            Err(e) => {
                networks.push(PerNetwork::one(&net, Err(e)));
                continue;
            }
        };
        if let Some(owner) = owner {
            let one = NetworkAccessCreateArgs {
                networks: vec![net.clone()],
                forwarded: true,
                ..args.clone()
            };
            let reply = dispatch::cli::exec_remote::<NetworkAccessCreate>(&owner, one, ctx).await;
            networks.push(PerNetwork::forwarded(&net, &owner, reply));
            continue;
        }
        let out = async {
            provision(
                &verified_caller(ctx)?,
                &net,
                &args.user_id,
                args.invite_id.clone(),
                &args.grants,
                args.allow_control_plane,
                ctx.dry_run(),
            )
            .await
        }
        .await;
        networks.push(PerNetwork::one(&net, out));
    }
    Ok(PerNetwork { networks })
}

/// [MUTATES STATE] Replace a user's grants on one or more networks: on each,
/// their rule then allows exactly these targets and nothing else. Each network
/// runs on the member owning its enrollment; one failing undoes none of the
/// others.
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
) -> Result<PerNetwork<AccessChange>> {
    let mut networks = Vec::new();
    for net in distinct(&args.networks)? {
        let owner = match forward_target(&args.user_id, &net, args.forwarded) {
            Ok(o) => o,
            Err(e) => {
                networks.push(PerNetwork::one(&net, Err(e)));
                continue;
            }
        };
        if let Some(owner) = owner {
            let one = NetworkAccessUpdateArgs {
                networks: vec![net.clone()],
                forwarded: true,
                ..args.clone()
            };
            let reply = dispatch::cli::exec_remote::<NetworkAccessUpdate>(&owner, one, ctx).await;
            networks.push(PerNetwork::forwarded(&net, &owner, reply));
            continue;
        }
        let out = async {
            apply(
                &verified_caller(ctx)?,
                &net,
                &args.user_id,
                &args.grants,
                args.allow_control_plane,
                ctx.dry_run(),
            )
            .await
        }
        .await;
        networks.push(PerNetwork::one(&net, out));
    }
    Ok(PerNetwork { networks })
}

/// [MUTATES STATE] Remove a user from one or more networks: on each, removes
/// their rule, their untagged devices and any pending invitation, and reports
/// any step that failed. Refused for network admins unless
/// `allowPrivilegedRole`. Each network runs on the member owning its
/// enrollment; one failing undoes none of the others.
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
) -> Result<PerNetwork<RevokeReport>> {
    let overrides = RevokeOverrides {
        allow_privileged_role: args.allow_privileged_role,
        remove_tagged_devices: args.remove_tagged_devices,
    };
    let mut networks = Vec::new();
    for net in distinct(&args.networks)? {
        let owner = match forward_target(&args.user_id, &net, args.forwarded) {
            Ok(o) => o,
            Err(e) => {
                networks.push(PerNetwork::one(&net, Err(e)));
                continue;
            }
        };
        if let Some(owner) = owner {
            let one = NetworkAccessDeleteArgs {
                networks: vec![net.clone()],
                forwarded: true,
                ..args.clone()
            };
            let reply = dispatch::cli::exec_remote::<NetworkAccessDelete>(&owner, one, ctx).await;
            networks.push(PerNetwork::forwarded(&net, &owner, reply));
            continue;
        }
        let out = async {
            revoke(
                &verified_caller(ctx)?,
                &net,
                &args.user_id,
                overrides,
                ctx.dry_run(),
            )
            .await
        }
        .await;
        networks.push(PerNetwork::one(&net, out));
    }
    Ok(PerNetwork { networks })
}

/// The devices a user has on a network.
#[orca_tool(domain = "network.access.device", verb = "list", role = "admin")]
async fn network_access_device_list(
    args: NetworkAccessUserArgs,
    _ctx: &contract::ToolCtx,
) -> Result<DeviceList> {
    devices(&args.network_id, &args.user_id).await
}

/// [MUTATES STATE] Issue a device for an enrolled user on a network whose
/// devices join with a key or configuration (headscale, WireGuard). Returns
/// the credential once; show it only to that user. Runs on the owning member.
#[orca_tool(
    domain = "network.access.device",
    verb = "create",
    role = "admin",
    risk = "high",
    data_mutation = false
)]
async fn network_access_device_create(
    args: NetworkAccessDeviceCreateArgs,
    ctx: &contract::ToolCtx,
) -> Result<IssuedDevice> {
    if let Some(owner) = forward_target(&args.user_id, &args.network_id, args.forwarded)? {
        let args = NetworkAccessDeviceCreateArgs {
            forwarded: true,
            ..args
        };
        return dispatch::cli::exec_remote::<NetworkAccessDeviceCreate>(&owner, args, ctx).await;
    }
    issue_device(
        &verified_caller(ctx)?,
        &args.network_id,
        &args.user_id,
        &args.device_name,
        args.public_key,
        ctx.dry_run(),
    )
    .await
}

#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct NetworkView {
    pub id: Id,
    pub name: String,
    pub provider: String,
    pub settings: BTreeMap<String, String>,
    /// Users with an active enrollment, on any member.
    pub enrolled: u32,
}

#[derive(Serialize, Deserialize, JsonSchema, Debug)]
#[serde(rename_all = "camelCase")]
pub struct NetworkList {
    pub networks: Vec<NetworkView>,
}

#[derive(clap::Args, Serialize, Deserialize, JsonSchema, Debug)]
#[serde(rename_all = "camelCase")]
pub struct NetworkCreateArgs {
    /// A unique name, e.g. `home-tailnet`.
    #[arg(long)]
    pub name: String,
    /// The provider plugin serving it, e.g. `tailscale`.
    #[arg(long)]
    pub provider: String,
    /// Non-secret provider settings, one `key=value` per flag, e.g.
    /// `tailnet=example.com` or `credentials=tailscale.home`.
    #[arg(long = "setting", value_parser = parse_setting)]
    #[serde(default)]
    pub settings: Vec<(String, String)>,
}

#[derive(clap::Args, Serialize, Deserialize, JsonSchema, Debug)]
#[serde(rename_all = "camelCase")]
pub struct NetworkDeleteArgs {
    /// The network.
    #[arg(long)]
    pub network_id: Id,
    /// Set on a call forwarded to the owning member, which never forwards it on.
    #[arg(skip)]
    #[serde(default)]
    pub forwarded: bool,
}

#[derive(clap::Args, Serialize, Deserialize, JsonSchema, Debug)]
#[serde(rename_all = "camelCase")]
pub struct NetworkListArgs {}

fn view(
    conn: &rusqlite::Connection,
    row: &db::access_networks::AccessNetwork,
) -> Result<NetworkView> {
    let n = network_of(row)?;
    Ok(NetworkView {
        id: n.id,
        name: n.name,
        provider: row.provider.clone(),
        settings: n.settings,
        enrolled: db::access_networks::enrolled_count(conn, &row.id)?,
    })
}

/// The networks users can be shared onto.
#[orca_tool(domain = "network.access.network", verb = "list", role = "admin")]
async fn network_access_network_list(
    _args: NetworkListArgs,
    _ctx: &contract::ToolCtx,
) -> Result<NetworkList> {
    db::pool::Db::process().read(|c| {
        let networks = db::access_networks::list(c)?
            .iter()
            .map(|r| view(c, r))
            .collect::<Result<_>>()?;
        Ok(NetworkList { networks })
    })
}

/// [MUTATES STATE] Register a network users can be shared onto, served by a
/// loaded provider plugin. Secrets stay in orca secrets; settings only name
/// them.
#[orca_tool(
    domain = "network.access.network",
    verb = "create",
    role = "admin",
    risk = "high"
)]
async fn network_access_network_create(
    args: NetworkCreateArgs,
    ctx: &contract::ToolCtx,
) -> Result<NetworkView> {
    let by = verified_caller(ctx)?;
    na::provider_named(&args.provider)?;
    let name = args.name.trim();
    if name.is_empty() {
        bail!("a network needs a name");
    }
    let settings: BTreeMap<String, String> = args.settings.into_iter().collect();
    let row = db::access_networks::AccessNetwork {
        id: utils::id::new(),
        name: name.to_string(),
        provider: args.provider.clone(),
        settings: serde_json::to_string(&settings)?,
        origin_member: local_member()?,
        generation: 1,
        active: true,
        updated_at: utils::time::now_rfc3339(),
    };
    if !ctx.dry_run() {
        db::pool::Db::process().write(|c| db::access_networks::insert(c, &row))?;
        tracing::info!(target: "audit", caller = %by, op = "network.create", network = %row.id, provider = %row.provider, "network access");
    }
    db::pool::Db::process().read(|c| view(c, &row))
}

/// [MUTATES STATE] Retire a network. Refused while any user is enrolled on it;
/// remove them first. Runs on the member that registered it.
#[orca_tool(
    domain = "network.access.network",
    verb = "delete",
    role = "admin",
    risk = "high"
)]
async fn network_access_network_delete(
    args: NetworkDeleteArgs,
    ctx: &contract::ToolCtx,
) -> Result<NetworkView> {
    let id = args.network_id.as_str();
    let row = network_row(id)?;
    let local = local_member()?;
    if let Some(origin) = next_hop(Some(&row.origin_member), &local, args.forwarded)? {
        let origin = origin.to_string();
        let args = NetworkDeleteArgs {
            forwarded: true,
            ..args
        };
        return dispatch::cli::exec_remote::<NetworkAccessNetworkDelete>(&origin, args, ctx).await;
    }
    let by = verified_caller(ctx)?;
    let v = db::pool::Db::process().read(|c| view(c, &row))?;
    if v.enrolled > 0 {
        bail!(
            "{} users are still enrolled on `{}`; remove them first",
            v.enrolled,
            v.name
        );
    }
    if !ctx.dry_run() {
        db::pool::Db::process()
            .write(|c| db::access_networks::retire(c, id, &utils::time::now_rfc3339()))?;
        tracing::info!(target: "audit", caller = %by, op = "network.delete", network = %id, "network access");
    }
    Ok(v)
}

#[cfg(test)]
mod tests {
    use super::*;
    use contract::network_access::SplitDomain;

    fn route(kind: &str, scheme: &str, value: &str, port: Option<u16>) -> Route {
        Route::new(kind, scheme, value, port)
    }

    fn open() -> ControlPlane {
        ControlPlane::default()
    }

    fn ip(s: &str) -> IpAddr {
        s.parse().unwrap()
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

    fn claim(owner: &str, address: &str, port: Option<u16>) -> Claim {
        Claim {
            owner: owner.into(),
            address: ip(address),
            port,
        }
    }

    fn target(address: &str, hostname: Option<&str>) -> AccessTarget {
        AccessTarget {
            grant: "sonarr".into(),
            address: ip(address),
            port: 443,
            protocol: Protocol::Tcp,
            hostname: hostname.map(str::to_string),
        }
    }

    fn enrolled(updated_at: &str, active: bool) -> Enrolled {
        Enrolled {
            user_id: "u".into(),
            network_id: "net".into(),
            enrollment: NetworkEnrollment::default(),
            generation: 1,
            active,
            updated_at: updated_at.into(),
        }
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
        let got: Vec<(String, u16)> = ingress_of("sonarr", &routes)
            .unwrap()
            .into_iter()
            .map(|i| (i.hostname, i.port))
            .collect();
        assert_eq!(
            got,
            vec![
                ("sonarr.example.com".into(), 443),
                ("sonarr.lan".into(), 80),
                ("alt.example.com".into(), 8443)
            ]
        );
    }

    #[test]
    fn a_bad_ingress_is_a_deterministic_refusal() {
        let err = ingress_of("sonarr", &[route("fqdn", "https", "10.0.0.16", None)]).unwrap_err();
        assert!(is_refusal(&err) && err.to_string().contains("not a hostname"));
        assert!(is_refusal(
            &ingress_of("x", &[route("fqdn", "ws", "x.example.com", None)]).unwrap_err()
        ));
        assert!(is_refusal(&ingress_of("x", &[]).unwrap_err()));
    }

    #[test]
    fn backends_are_lan_address_routes_with_ports() {
        let routes = [
            route("lan_v4", "http", "10.0.0.20", Some(8989)),
            route("lan_v4", "http", "10.0.0.21", None),
            route("lan_v4", "http", "sonarr.lan", Some(8989)),
            route("fqdn", "https", "sonarr.example.com", None),
        ];
        assert_eq!(backends_of(&routes), vec![(ip("10.0.0.20"), 8989)]);
    }

    #[test]
    fn a_shared_address_names_the_other_service() {
        let others = vec![
            claim("radarr", "10.0.0.16", Some(443)),
            claim("lidarr", "10.0.0.17", None),
        ];
        let at = |a: &str, p| shared_with(ip(a), p, &others);
        assert_eq!(at("10.0.0.16", None), Some("radarr"));
        assert_eq!(at("10.0.0.16", Some(8989)), None);
        assert_eq!(at("10.0.0.17", Some(8686)), Some("lidarr"));
        assert_eq!(at("10.0.0.18", None), None);
    }

    #[tokio::test]
    async fn other_services_include_disabled_instances_and_fail_on_unresolvable_hosts() {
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
        let err = other_services("sonarr", &unresolvable).await.unwrap_err();
        assert!(!is_refusal(&err), "a lookup failure may pass on retry");
    }

    #[tokio::test]
    async fn a_backend_shared_with_another_service_is_refused() {
        let sonarr = row(
            "sonarr/main",
            true,
            vec![route("lan_v4", "http", "10.0.0.20", Some(8989))],
        );
        let rows = vec![
            sonarr.clone(),
            row(
                "radarr/old",
                false,
                vec![route("lan_v4", "http", "10.0.0.20", Some(8989))],
            ),
        ];
        let err = targets_of_service("sonarr", &rows, &open())
            .await
            .unwrap_err();
        assert!(is_refusal(&err) && err.to_string().contains("also serves `radarr`"));
        let apart = vec![
            sonarr,
            row(
                "radarr/old",
                false,
                vec![route("lan_v4", "http", "10.0.0.20", Some(7878))],
            ),
        ];
        let t = targets_of_service("sonarr", &apart, &open()).await.unwrap();
        assert_eq!(t.len(), 1);
        assert_eq!(t[0].port, 8989);
    }

    #[test]
    fn an_ingress_on_a_reverse_proxy_or_another_service_is_refused() {
        let others = vec![
            claim("caddy", "10.0.0.2", Some(8443)),
            claim("radarr", "10.0.0.16", Some(443)),
        ];
        let at = |a: &str| refuse_shared_ingress("sonarr", "sonarr.example.com", ip(a), &others);
        assert!(
            at("10.0.0.2")
                .unwrap_err()
                .to_string()
                .contains("`caddy` reverse proxy")
        );
        assert!(
            at("10.0.0.16")
                .unwrap_err()
                .to_string()
                .contains("also serves `radarr`")
        );
        assert!(at("10.0.0.3").is_ok());
    }

    #[tokio::test]
    async fn a_disabled_instance_grants_nothing() {
        let rows = vec![row(
            "sonarr/main",
            false,
            vec![route("lan_v4", "http", "10.0.0.20", Some(8989))],
        )];
        let err = targets_of_service("sonarr", &rows, &open())
            .await
            .unwrap_err();
        assert!(err.to_string().contains("no enabled instance"), "{err}");
    }

    #[test]
    fn an_unknown_gateway_refuses_without_the_override() {
        let err = known_gateways(vec![], false).unwrap_err().to_string();
        assert!(err.contains("allowControlPlane"), "{err}");
        assert!(known_gateways(vec![], true).unwrap().is_empty());
        assert_eq!(
            known_gateways(vec![ip("10.0.0.1")], false).unwrap(),
            vec![ip("10.0.0.1")]
        );
    }

    #[test]
    fn a_set_but_unparseable_gateway_variable_refuses() {
        let ok = env_gateways(&[
            ("A", Some(" 10.0.0.1 ".into())),
            ("B", None),
            ("C", Some(String::new())),
        ]);
        assert_eq!(ok.unwrap(), vec![ip("10.0.0.1")]);
        let err = env_gateways(&[("ORCA_ROUTER_GUARD_IP", Some("router".into()))])
            .unwrap_err()
            .to_string();
        assert!(err.contains("ORCA_ROUTER_GUARD_IP"), "{err}");
    }

    #[tokio::test]
    async fn control_plane_hosts_resolve_by_name_or_literal() {
        assert_eq!(
            host_addresses("[fd00::9]").await.unwrap(),
            vec![ip("fd00::9")]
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
            assert!(cp.check(ip(ok), 443).is_ok(), "{ok}");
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
            let err = cp.check(ip(bad), 443).unwrap_err();
            assert!(is_refusal(&err), "{bad}");
        }
        assert!(cp.check(ip("10.0.0.5"), 0).is_err());
        assert_eq!(
            cp.check(ip("::ffff:10.0.0.5"), 443).unwrap(),
            ip("10.0.0.5")
        );
    }

    #[test]
    fn the_control_plane_needs_an_explicit_override_on_every_port() {
        let cp = ControlPlane {
            denied: [QUAD100[0], ip("10.0.0.1"), ip("10.0.0.10")]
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
            let err = cp.check(ip(addr), port).unwrap_err();
            assert!(
                is_refusal(&err) && err.to_string().contains("allowControlPlane"),
                "{addr}:{port}"
            );
        }
        assert!(cp.check(QUAD100[0], 53).is_err());
        assert!(
            cp.check(Ipv4Addr::new(169, 254, 169, 254).into(), 80)
                .is_err()
        );
        assert!(cp.check(ip("10.0.0.11"), 8989).is_ok());
        let allowed = ControlPlane { allow: true, ..cp };
        assert!(allowed.check(ip("10.0.0.1"), 443).is_ok());
    }

    fn dns() -> ResolverList {
        ResolverList {
            domains: vec![
                SplitDomain {
                    domain: "example.com".into(),
                    resolvers: vec![ip("10.0.0.1"), ip("10.0.0.53")],
                },
                SplitDomain {
                    domain: "gw.lan".into(),
                    resolvers: vec![ip("10.0.0.1")],
                },
            ],
        }
    }

    fn gateway_denied() -> ControlPlane {
        ControlPlane {
            denied: [ip("10.0.0.1")].into_iter().collect(),
            allow: false,
        }
    }

    #[test]
    fn a_refused_resolver_is_dropped_and_only_fails_the_grant_needing_it() {
        let cp = gateway_denied();
        assert_eq!(
            resolvers_for(
                &[target("10.0.0.16", Some("Sonarr.Example.com."))],
                &dns(),
                &cp
            )
            .unwrap(),
            vec![ip("10.0.0.53")]
        );
        assert!(
            resolvers_for(&[target("10.0.0.16", Some("other.net"))], &dns(), &cp)
                .unwrap()
                .is_empty()
        );
        let err =
            resolvers_for(&[target("10.0.0.17", Some("nas.gw.lan"))], &dns(), &cp).unwrap_err();
        assert!(is_refusal(&err), "{err}");

        let r = assemble(
            vec![
                (
                    "sonarr".into(),
                    Ok(vec![target("10.0.0.16", Some("sonarr.example.com"))]),
                ),
                (
                    "nas".into(),
                    Ok(vec![target("10.0.0.17", Some("nas.gw.lan"))]),
                ),
                ("ssh".into(), Ok(vec![target("10.0.0.18", None)])),
            ],
            &dns(),
            &cp,
        );
        let addrs: Vec<IpAddr> = r.targets.iter().map(|t| t.address).collect();
        assert_eq!(addrs, vec![ip("10.0.0.16"), ip("10.0.0.18")]);
        assert_eq!(r.resolvers, vec![ip("10.0.0.53")]);
        assert_eq!(r.refused.len(), 1);
        assert!(r.refused[0].starts_with("grant `nas`"), "{:?}", r.refused);
    }

    #[tokio::test]
    async fn only_refusals_are_per_grant_and_host_grants_dedupe() {
        let grants = vec![
            AccessGrant::Host {
                address: ip("10.0.0.53"),
                port: 53,
                protocol: Protocol::Udp,
            },
            AccessGrant::Host {
                address: ip("8.8.8.8"),
                port: 53,
                protocol: Protocol::Udp,
            },
        ];
        let per = targets_per_grant(&grants, &open()).await.unwrap();
        assert!(per[0].1.is_ok());
        assert!(is_refusal(per[1].1.as_ref().unwrap_err()));
        let dup = vec![
            grants[0].clone(),
            AccessGrant::Host {
                address: ip("::ffff:10.0.0.53"),
                port: 53,
                protocol: Protocol::Udp,
            },
        ];
        let r = assemble(
            targets_per_grant(&dup, &open()).await.unwrap(),
            &ResolverList::default(),
            &open(),
        );
        assert_eq!(r.targets.len(), 1);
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
    fn invites_expire_from_the_invitation_time() {
        let now = Timestamp::parse_rfc3339("2026-12-10T00:00:00Z").unwrap();
        assert!(expired(Some("2026-12-07T23:59:59Z"), &now));
        assert!(expired(Some("2026-12-08T00:00:00Z"), &now));
        assert!(!expired(Some("2026-12-08T00:00:01Z"), &now));
        assert!(expired(Some("not a time"), &now));
        assert!(expired(None, &now));
    }

    #[test]
    fn writes_route_to_the_owning_member() {
        assert_eq!(elsewhere(Some("b"), "a"), Some("b"));
        assert_eq!(elsewhere(Some("a"), "a"), None);
        assert_eq!(elsewhere(None, "a"), None);
    }

    #[test]
    fn a_background_pass_acts_only_on_the_row_it_listed() {
        let listed = enrolled("2026-12-06T00:00:00Z", true);
        assert!(still_current(&listed, Some(&listed.clone())));
        assert!(!still_current(
            &listed,
            Some(&enrolled("2026-12-06T00:00:01Z", true))
        ));
        assert!(!still_current(
            &listed,
            Some(&enrolled("2026-12-06T00:00:00Z", false))
        ));
        assert!(!still_current(&listed, None));
        assert!(!still_current(
            &enrolled("x", false),
            Some(&enrolled("x", false))
        ));
    }

    #[tokio::test]
    async fn writes_for_one_user_and_network_never_interleave() {
        let inside = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let tasks: Vec<_> = (0..8)
            .map(|_| {
                let inside = inside.clone();
                tokio::spawn(async move {
                    let lock = lock_for("race-user", "net-a");
                    let _held = lock.lock().await;
                    let n = inside.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    assert_eq!(n, 0, "two writers held the same enrollment");
                    tokio::task::yield_now().await;
                    inside.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
                })
            })
            .collect();
        for t in tasks {
            t.await.unwrap();
        }
        let a = lock_for("race-user", "net-a");
        let other = lock_for("race-user", "net-b");
        let _a = a.lock().await;
        assert!(other.try_lock().is_ok(), "other networks are independent");
        assert!(lock_for("race-user", "net-a").try_lock().is_err());
    }

    #[tokio::test]
    async fn a_background_pass_skips_a_row_changed_while_it_waited() {
        let listed = Enrolled {
            user_id: utils::id::new(),
            ..enrolled("2026-12-06T00:00:00Z", true)
        };
        let ran = while_current(&listed, || async { Ok(AccessChange::default()) }).await;
        assert!(
            ran.is_none() || ran.is_some_and(|r| r.is_err()),
            "row not stored: never acted on"
        );
    }

    fn net(n: u8) -> Id {
        format!("01900000-0000-7000-8000-0000000000{n:02x}")
            .parse()
            .unwrap()
    }

    #[test]
    fn a_fan_out_names_each_network_once() {
        assert!(distinct(&[]).is_err());
        assert_eq!(
            distinct(&[net(1), net(2), net(1)]).unwrap(),
            vec![net(1), net(2)]
        );
    }

    #[test]
    fn each_network_reports_its_own_outcome() {
        let ok = PerNetwork::one(&net(1), Ok(3));
        let bad = PerNetwork::<i32>::one(&net(2), Err(anyhow!("tailnet unreachable")));
        assert_eq!(
            (ok.status, ok.outcome, ok.error),
            (Status::Done, Some(3), None)
        );
        assert_eq!(bad.status, Status::Failed);
        assert_eq!(bad.error.as_deref(), Some("tailnet unreachable"));
    }

    #[test]
    fn a_forward_with_no_answer_is_unknown_not_failed() {
        let lost =
            PerNetwork::<i32>::forwarded(&net(1), "member-b", Err(anyhow!("connection reset")));
        assert_eq!(lost.status, Status::Unknown);
        assert!(
            lost.error
                .unwrap()
                .contains("check the enrollment on that member")
        );
        let refused = anyhow::Error::new(crate::mesh::refusal::PeerRefusal("denied".into()))
            .context("mesh exec");
        let answered = PerNetwork::<i32>::forwarded(&net(1), "member-b", Err(refused));
        assert_eq!(answered.status, Status::Failed);
        let reply = PerNetwork {
            networks: vec![PerNetwork::one(&net(1), Ok(7))],
        };
        let done = PerNetwork::forwarded(&net(1), "member-b", Ok(reply));
        assert_eq!((done.status, done.outcome), (Status::Done, Some(7)));
        let empty =
            PerNetwork::<i32>::forwarded(&net(1), "member-b", Ok(PerNetwork { networks: vec![] }));
        assert_eq!(empty.status, Status::Unknown);
    }

    #[test]
    fn a_forwarded_call_never_hops_again_or_claims_an_enrollment() {
        assert_eq!(next_hop(Some("b"), "a", false).unwrap(), Some("b"));
        assert_eq!(next_hop(Some("a"), "a", false).unwrap(), None);
        assert_eq!(next_hop(None, "a", false).unwrap(), None);
        assert_eq!(next_hop(Some("a"), "a", true).unwrap(), None);
        let loop_err = next_hop(Some("b"), "a", true).unwrap_err().to_string();
        assert!(loop_err.contains("second hop"), "{loop_err}");
        assert!(next_hop(None, "a", true).is_err());
    }

    #[test]
    fn stale_pending_provisioning_and_old_invites_are_due() {
        let now = Timestamp::parse_rfc3339("2026-12-10T00:00:00Z").unwrap();
        let mut e = enrolled("2026-12-01T00:00:00Z", true);
        assert!(!due(&e, &now));
        e.enrollment.pending = true;
        assert!(due(&e, &now));
        e.updated_at = "2026-12-09T23:00:00Z".into();
        assert!(!due(&e, &now));
        e.enrollment.pending = false;
        e.enrollment.enrollment_ref = Some("7".into());
        e.enrollment.invited_at = Some("2026-12-01T00:00:00Z".into());
        assert!(due(&e, &now));
    }

    #[test]
    fn settings_are_key_value_pairs() {
        assert_eq!(
            parse_setting("tailnet=example.com").unwrap(),
            ("tailnet".into(), "example.com".into())
        );
        assert_eq!(parse_setting("k=a=b").unwrap().1, "a=b");
        assert!(parse_setting("tailnet").is_err());
        assert!(parse_setting("=x").is_err());
    }

    #[test]
    fn a_network_row_becomes_the_seam_network() {
        let row = db::access_networks::AccessNetwork {
            id: net(3).to_string(),
            name: "home".into(),
            provider: "tailscale".into(),
            settings: r#"{"tailnet":"example.com"}"#.into(),
            origin_member: "member-a".into(),
            generation: 1,
            active: true,
            updated_at: String::new(),
        };
        let n = network_of(&row).unwrap();
        assert_eq!(n.id, net(3));
        assert_eq!(
            n.settings.get("tailnet").map(String::as_str),
            Some("example.com")
        );
        let bad = db::access_networks::AccessNetwork {
            settings: "[]".into(),
            ..row
        };
        assert!(network_of(&bad).is_err());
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
