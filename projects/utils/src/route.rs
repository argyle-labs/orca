//! Ordered endpoint reachability paths.
//!
//! An addressable thing (a plugin endpoint, a mesh peer, a mounted share) is
//! reachable by several independent paths — a LAN `IP`, an IPv6 address, a
//! Tailscale address, an FQDN via a reverse proxy, or a local unix socket.
//! There is **no scalar `baseUrl`/`host`/`url`/`socketPath` anywhere**: every
//! addressable thing carries ONE ordered `routes: Vec<Route>`, index 0 = the
//! primary/base, the rest alternates in priority order. A consumer tries each
//! enabled [`Route`] in order until one answers.
//!
//! This is the single shared type across the whole system — the mesh
//! (`contract::ClaimAddress`, `db::MeshPeerAddress`, `system::mesh::PeerAddressDto`)
//! and every plugin endpoint (`#[endpoint_resource]`'s built-in `routes`
//! column) all use `Route`, not just a shared field name. `utils` is the
//! dependency-free leaf so this one type can be shared without a dependency
//! cycle.
//!
//! A `Route` is a reachability path, NOT an IP routing-table entry or an HTTP
//! route — the mandatory [`Route::kind`] tag (`lan_v4`, `tailscale_v4`, `unix`,
//! …) disambiguates.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::net::{IpAddr, Ipv4Addr};

/// One reachable path to an addressable thing.
///
/// The URL is reconstructed at resolve time as `scheme://value[:port]` — the
/// pieces are stored separately so there is no scalar URL to drift, and so a
/// per-plugin scheme (a websocket `ws://`, a unix socket) is data, not
/// hardcoded logic.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Route {
    /// Network-path label driving priority + operator intent:
    /// `lan_v4` | `lan_v6` | `tailscale_v4` | `tailscale_v6` | `fqdn` | `unix`.
    pub kind: String,
    /// Transport scheme: `http` | `https` | `ws` | `wss` | `unix` | … .
    /// `None` for mesh peers (dialed by `value:port`, no URL scheme).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scheme: Option<String>,
    /// The BARE host / IP (or filesystem path when `kind`/`scheme` = `unix`).
    /// Never a full URL — no scheme, no port.
    pub value: String,
    /// Port, when applicable. `None` for schemeless mesh entries that carry the
    /// port elsewhere, or for unix sockets.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub port: Option<u16>,
    /// Export / share path on the server, for a route that addresses a mount
    /// source rather than an HTTP endpoint. An NFS `host:/export` source folds
    /// to `value = host`, `path = "/export"`; an SMB `//server/share` to
    /// `value = server`, `path = "/share"`. `None` for endpoint/mesh routes,
    /// which have no export path.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    /// When `false`, resolvers skip this entry without probing.
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// Desired-state intent: when `true`, orca should *realize* this route in the
    /// world via the route-realization capability — fanning it out to every
    /// registered realizer that handles its kind (an `fqdn` to Caddy + AdGuard +
    /// Tailscale DNS; an ip/address to an OPNsense static route). A descriptive
    /// route (a learned peer/topology address) leaves this `false` and is never
    /// registered; only a route a consumer explicitly asks to register sets it.
    #[serde(default, skip_serializing_if = "is_false")]
    pub register: bool,

    // ── mesh-only, defaulted so plugin endpoints ignore them ──────────────────
    /// How this route was learned (`mdns`, `proxmox`, `autodetect`, …).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    /// Human display label for the path, when the mesh has one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind_label: Option<String>,
    /// Epoch-millis this route was last observed reachable, when tracked.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_seen_at: Option<i64>,
}

fn default_true() -> bool {
    true
}

fn is_false(b: &bool) -> bool {
    !*b
}

impl Route {
    /// An enabled plugin-endpoint route: `scheme://value:port`.
    pub fn new(
        kind: impl Into<String>,
        scheme: impl Into<String>,
        value: impl Into<String>,
        port: Option<u16>,
    ) -> Self {
        Self {
            kind: kind.into(),
            scheme: Some(scheme.into()),
            value: value.into(),
            port,
            path: None,
            enabled: true,
            register: false,
            source: None,
            kind_label: None,
            last_seen_at: None,
        }
    }

    /// A *learned* schemeless mesh route: dialed by `value`, tagged with where
    /// it was learned (`source`) and when it was last observed reachable
    /// (`last_seen_at`, epoch seconds). The one constructor for turning an
    /// addressing DB row (`mesh_peer_addresses`, `host_addressing`) into a
    /// [`Route`] — callers never hand-assemble the `source`/`last_seen_at`
    /// `Option` wrapping. `kind_label` is left unset; it is a presentation
    /// concern stamped at the edge (the mesh label vocabulary lives in `system`).
    pub fn learned(
        kind: impl Into<String>,
        value: impl Into<String>,
        source: impl Into<String>,
        last_seen_at: i64,
    ) -> Self {
        Self {
            source: Some(source.into()),
            last_seen_at: Some(last_seen_at),
            ..Self::mesh(kind, value, None)
        }
    }

    /// A schemeless mesh route: dialed by `value` (+ optional `port`), no URL.
    pub fn mesh(kind: impl Into<String>, value: impl Into<String>, port: Option<u16>) -> Self {
        Self {
            kind: kind.into(),
            scheme: None,
            value: value.into(),
            port,
            path: None,
            enabled: true,
            register: false,
            source: None,
            kind_label: None,
            last_seen_at: None,
        }
    }

    /// Reconstruct the base URL `scheme://value[:port]`, or `None` when this
    /// route has no scheme (a schemeless mesh entry that is not URL-addressable).
    /// An IPv6 literal `value` is bracketed. No trailing slash, no path — the
    /// caller appends any plugin-specific suffix.
    pub fn base_url(&self) -> Option<String> {
        let scheme = self.scheme.as_ref()?;
        let host = if self.value.contains(':') && !self.value.starts_with('[') {
            // Bare IPv6 literal → bracket it for URL authority form.
            format!("[{}]", self.value)
        } else {
            self.value.clone()
        };
        Some(match self.port {
            Some(p) => format!("{scheme}://{host}:{p}"),
            None => format!("{scheme}://{host}"),
        })
    }
}

/// An ordered, priority-ranked set of reachability [`Route`]s for one
/// addressable thing.
///
/// This is the first-class collection the "no scalar URL — one ordered
/// `routes[]`" rule is built on: index 0 is the primary/base, the rest are
/// alternates in descending priority, and a consumer walks them in order until
/// one answers. The ordering-is-priority invariant, dedup, and the primary /
/// enabled accessors live HERE (as methods) instead of being re-implemented at
/// every call site over a bare `Vec<Route>`.
///
/// `#[serde(transparent)]` so it is wire- and column-identical to the
/// `Vec<Route>` it replaces (a bare JSON array) — no migration of stored rows.
/// Deref to `[Route]` gives every slice method (`iter`, `first`, `is_empty`,
/// `len`, `contains`) for free, and deref coercion lets a `&Routes` pass
/// wherever a `&[Route]` is expected (e.g. the plugin-toolkit resolver).
#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(transparent)]
pub struct Routes(Vec<Route>);

impl Routes {
    /// An empty set.
    pub fn new() -> Self {
        Self(Vec::new())
    }

    /// Append `route` unless an equal-identity path (same `kind` + `value`,
    /// matching the `mesh_peer_addresses` PK and the inventory union semantics)
    /// is already present. Preserves priority order — the first occurrence
    /// wins, so a higher-priority earlier entry is never displaced by a later
    /// duplicate.
    pub fn push(&mut self, route: Route) {
        if !self
            .0
            .iter()
            .any(|r| r.kind == route.kind && r.value == route.value)
        {
            self.0.push(route);
        }
    }

    /// Number of routes in the set (enabled or not).
    pub fn len(&self) -> usize {
        self.0.len()
    }

    /// True when the set holds no routes. Named inherently (not only via the
    /// `Deref` slice method) so it is reachable as a `Routes::is_empty` path in
    /// `#[serde(skip_serializing_if = "Routes::is_empty")]`.
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// The primary reachable path: the first enabled route. `None` when the set
    /// is empty or every route is disabled.
    pub fn primary(&self) -> Option<&Route> {
        self.0.iter().find(|r| r.enabled)
    }

    /// The enabled routes in priority order — the sequence a resolver probes.
    pub fn enabled(&self) -> impl Iterator<Item = &Route> {
        self.0.iter().filter(|r| r.enabled)
    }

    /// The highest-priority route of a given `kind` (`"lan_v4"`, `"fqdn"`, …).
    pub fn find_kind(&self, kind: &str) -> Option<&Route> {
        self.0.iter().find(|r| r.kind == kind)
    }

    /// Consume into the underlying `Vec<Route>`.
    /// The primary reachable URL (`scheme://value[:port]`) — the first enabled,
    /// URL-addressable route. Empty when nothing here is URL-addressable.
    ///
    /// This is the single-URL convenience for a caller that probes one path; a
    /// caller that wants failover walks [`Routes::enabled`] in priority order
    /// itself. There is no scalar `base_url` anywhere — reachability IS the
    /// ordered set, and this only reconstructs a URL from it.
    pub fn primary_url(&self) -> String {
        self.enabled()
            .find_map(|r| r.base_url())
            .unwrap_or_default()
    }

    /// The host port a workload should publish on. Taken from the dedicated
    /// `lan_v4` route — the LOCAL bind, distinct from the reach paths
    /// (fqdn/tailscale/wireguard) — falling back to `default`, the software's
    /// own in-container port, when no `lan_v4` route pins one.
    ///
    /// This is what lets N instances of one provider coexist on a host: each
    /// binds its own port.
    pub fn publish_port(&self, default: u16) -> u16 {
        self.find_kind("lan_v4")
            .and_then(|r| r.port)
            .unwrap_or(default)
    }

    /// The `host_ip:host_port:container_port` publish spec for a workload,
    /// bound to the member's `lan_v4` address (else `lan_v6`). A bare
    /// `host_port:container_port` binds every host interface, so this never
    /// widens: no usable LAN route is an error, not a wildcard.
    pub fn publish_spec(&self, container_port: u16) -> Result<String, PublishError> {
        let (ip, port) = self.lan_bind()?;
        Ok(publish_spec_for(
            ip,
            port.unwrap_or(container_port),
            container_port,
        ))
    }

    /// The validated LAN bind address and the port its route pins, if any.
    fn lan_bind(&self) -> Result<(IpAddr, Option<u16>), PublishError> {
        let route = self
            .find_kind("lan_v4")
            .or_else(|| self.find_kind("lan_v6"))
            .ok_or(PublishError::NoLanRoute)?;
        let ip = route
            .value
            .trim_matches(['[', ']'])
            .parse::<IpAddr>()
            .map_err(|_| PublishError::NotAnIp(route.value.clone()))?;
        Ok((publish_bind(ip, PublishScope::Lan)?, route.port))
    }

    /// `spec` (`[ip:]host_port:container_port[/proto]`, or a bare container
    /// port) with its bind address made explicit. A spec that names an address
    /// keeps it once [`check_publish`] accepts it; one that does not is bound
    /// to this set's LAN address, never to every interface.
    pub fn bind_publish(&self, spec: &str) -> Result<String, PublishError> {
        let parts = parse_publish(spec)?;
        if parts.ip.is_some() {
            check_publish(spec)?;
            return Ok(spec.trim().to_string());
        }
        let (ip, port) = self.lan_bind()?;
        let host_port = parts.host_port.or(port).unwrap_or(parts.container_port);
        Ok(format!(
            "{}{}",
            publish_spec_for(ip, host_port, parts.container_port),
            parts.protocol
        ))
    }

    /// The loopback-only publish spec, for a service that is reached solely
    /// from its own host and asks for that explicitly.
    pub fn loopback_publish_spec(&self, container_port: u16) -> String {
        publish_spec_for(
            IpAddr::V4(Ipv4Addr::LOCALHOST),
            self.publish_port(container_port),
            container_port,
        )
    }

    pub fn into_vec(self) -> Vec<Route> {
        self.0
    }
}

/// Where a published port may bind.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PublishScope {
    Lan,
    Loopback,
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum PublishError {
    #[error("no lan_v4 or lan_v6 route to publish on")]
    NoLanRoute,
    #[error("LAN route host `{0}` is not an IP address")]
    NotAnIp(String),
    #[error("refusing to publish on `{0}`: it binds every interface")]
    Wildcard(IpAddr),
    #[error("refusing to publish on `{0}`: not a unicast address")]
    NotUnicast(IpAddr),
    #[error("refusing to publish on loopback `{0}` without an explicit loopback scope")]
    LoopbackNotRequested(IpAddr),
    #[error("refusing to publish on `{0}`: a loopback scope needs a loopback address")]
    NotLoopback(IpAddr),
    #[error("refusing to publish on `{0}`: a LAN bind needs a private address")]
    NotPrivate(IpAddr),
    #[error("`{0}` is not a publish spec (`[ip:]host_port:container_port[/proto]`)")]
    Malformed(String),
    #[error("refusing to publish `{0}`: it names no bind address, so it binds every interface")]
    Unbound(String),
}

/// Validate `ip` as a publish bind address for `scope`.
pub fn publish_bind(ip: IpAddr, scope: PublishScope) -> Result<IpAddr, PublishError> {
    let ip = ip.to_canonical();
    if ip.is_unspecified() {
        return Err(PublishError::Wildcard(ip));
    }
    let broadcast = matches!(ip, IpAddr::V4(v4) if v4.is_broadcast());
    if ip.is_multicast() || broadcast {
        return Err(PublishError::NotUnicast(ip));
    }
    match (scope, ip.is_loopback()) {
        (PublishScope::Lan, true) => Err(PublishError::LoopbackNotRequested(ip)),
        (PublishScope::Loopback, false) => Err(PublishError::NotLoopback(ip)),
        (PublishScope::Lan, false) if !is_private_lan(ip) => Err(PublishError::NotPrivate(ip)),
        _ => Ok(ip),
    }
}

/// RFC 1918, CGNAT `100.64.0.0/10`, or IPv6 ULA `fc00::/7`. Link-local is
/// excluded: it is not a stable LAN address.
fn is_private_lan(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            let [a, b, ..] = v4.octets();
            v4.is_private() || (a == 100 && (b & 0xc0) == 64)
        }
        IpAddr::V6(v6) => (v6.segments()[0] & 0xfe00) == 0xfc00,
    }
}

struct PublishParts {
    ip: Option<IpAddr>,
    host_port: Option<u16>,
    container_port: u16,
    protocol: String,
}

fn parse_publish(spec: &str) -> Result<PublishParts, PublishError> {
    let malformed = || PublishError::Malformed(spec.to_string());
    let trimmed = spec.trim();
    let (body, protocol) = match trimmed.rsplit_once('/') {
        Some((body, proto)) => (body, format!("/{proto}")),
        None => (trimmed, String::new()),
    };
    let (ip, ports) = match body.strip_prefix('[') {
        Some(rest) => {
            let (ip, ports) = rest.split_once("]:").ok_or_else(malformed)?;
            (Some(ip), ports)
        }
        None => match body.matches(':').count() {
            0 | 1 => (None, body),
            2 => body
                .split_once(':')
                .map(|(ip, p)| (Some(ip), p))
                .ok_or_else(malformed)?,
            _ => return Err(malformed()),
        },
    };
    let ip = ip
        .map(|ip| ip.parse::<IpAddr>().map_err(|_| malformed()))
        .transpose()?;
    let (host_port, container_port) = match ports.split_once(':') {
        Some(("", c)) => (None, c),
        Some((h, c)) => (Some(h.parse::<u16>().map_err(|_| malformed())?), c),
        None if ip.is_none() => (None, ports),
        None => return Err(malformed()),
    };
    Ok(PublishParts {
        ip,
        host_port,
        container_port: container_port.parse().map_err(|_| malformed())?,
        protocol,
    })
}

/// Accept `spec` only when it names its bind address and that address passes
/// [`publish_bind`]: a loopback address is its own explicit request for
/// loopback scope; anything else must be a private LAN address.
pub fn check_publish(spec: &str) -> Result<(), PublishError> {
    let ip = parse_publish(spec)?
        .ip
        .ok_or_else(|| PublishError::Unbound(spec.trim().to_string()))?;
    let scope = if ip.to_canonical().is_loopback() {
        PublishScope::Loopback
    } else {
        PublishScope::Lan
    };
    publish_bind(ip, scope).map(|_| ())
}

/// True when a published port's host address binds every interface. An empty
/// host address counts: the runtime then binds all of them.
pub fn is_wildcard_bind(host_ip: &str) -> bool {
    let host = host_ip.trim().trim_matches(['[', ']']);
    host.is_empty()
        || host
            .parse::<IpAddr>()
            .is_ok_and(|ip| ip.to_canonical().is_unspecified())
}

fn publish_spec_for(ip: IpAddr, host_port: u16, container_port: u16) -> String {
    match ip {
        IpAddr::V4(v4) => format!("{v4}:{host_port}:{container_port}"),
        IpAddr::V6(v6) => format!("[{v6}]:{host_port}:{container_port}"),
    }
}

impl std::ops::Deref for Routes {
    type Target = [Route];
    fn deref(&self) -> &[Route] {
        &self.0
    }
}

impl From<Vec<Route>> for Routes {
    /// Adopt an existing vec as-is (order preserved; NOT de-duplicated — the
    /// caller asserted the order). Use [`Routes::push`] to dedup on insert.
    fn from(v: Vec<Route>) -> Self {
        Self(v)
    }
}

impl FromIterator<Route> for Routes {
    /// Collect with dedup-on-insert via [`Routes::push`], preserving priority.
    fn from_iter<I: IntoIterator<Item = Route>>(iter: I) -> Self {
        let mut routes = Routes::new();
        for r in iter {
            routes.push(r);
        }
        routes
    }
}

impl IntoIterator for Routes {
    type Item = Route;
    type IntoIter = std::vec::IntoIter<Route>;
    fn into_iter(self) -> Self::IntoIter {
        self.0.into_iter()
    }
}

impl<'a> IntoIterator for &'a Routes {
    type Item = &'a Route;
    type IntoIter = std::slice::Iter<'a, Route>;
    fn into_iter(self) -> Self::IntoIter {
        self.0.iter()
    }
}

/// Budget for the probe request itself; the shared client's first build is
/// awaited beforehand so a slow build (macOS proxy read) never counts against it.
#[cfg(feature = "http")]
const PROBE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(3);

/// Probe a base URL: any HTTP response (even 401/404) proves the host is
/// reachable; only a transport error (connect refused, DNS failure, timeout)
/// counts as down — which lets resolution survive a broken DNS path by falling
/// through to a raw-IP route.
#[cfg(feature = "http")]
pub async fn probe_http(url: &str, insecure: bool) -> bool {
    probe_with(crate::http::shared(), url, insecure).await
}

#[cfg(feature = "http")]
async fn probe_with(client: &crate::http::Client, url: &str, insecure: bool) -> bool {
    if client.ready(insecure).await.is_err() {
        return false;
    }
    match client
        .get(url)
        .insecure(insecure)
        .timeout(PROBE_TIMEOUT)
        .send()
        .await
    {
        Ok(_) => true,
        Err(crate::http::HttpError::Status { .. }) => true,
        Err(_) => false,
    }
}

fn last_good() -> &'static std::sync::Mutex<std::collections::HashMap<String, String>> {
    static CACHE: std::sync::OnceLock<std::sync::Mutex<std::collections::HashMap<String, String>>> =
        std::sync::OnceLock::new();
    CACHE.get_or_init(Default::default)
}

pub async fn resolve_reachable<F, Fut>(
    key: &str,
    routes: &[Route],
    probe: F,
) -> anyhow::Result<String>
where
    F: Fn(String) -> Fut,
    Fut: std::future::Future<Output = bool>,
{
    let candidates: Vec<(String, &Route)> = routes
        .iter()
        .filter(|r| r.enabled)
        .filter_map(|r| r.base_url().map(|u| (u, r)))
        .collect();
    if candidates.is_empty() {
        anyhow::bail!(
            "endpoint '{key}' has no enabled URL-addressable routes; register one with `--route kind=scheme://value[:port]`"
        );
    }
    // One route leaves nothing to choose; the request's own error is the answer.
    if let [(url, _)] = candidates.as_slice() {
        return Ok(url.clone());
    }

    let cached = last_good().lock().ok().and_then(|m| m.get(key).cloned());
    let mut order: Vec<&(String, &Route)> = Vec::with_capacity(candidates.len());
    if let Some(url) = &cached
        && let Some(hit) = candidates.iter().find(|(u, _)| u == url)
    {
        order.push(hit);
    }
    for c in &candidates {
        if !order.iter().any(|(u, _)| *u == c.0) {
            order.push(c);
        }
    }

    let mut tried: Vec<String> = Vec::new();
    for (url, route) in order {
        if probe(url.clone()).await {
            if let Ok(mut m) = last_good().lock() {
                m.insert(key.to_string(), url.clone());
            }
            return Ok(url.clone());
        }
        tried.push(format!("{}={}", route.kind, url));
    }
    anyhow::bail!(
        "endpoint '{key}' unreachable on all {} registered path(s): {}",
        tried.len(),
        tried.join(", ")
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lan(kind: &str, value: &str, port: Option<u16>) -> Routes {
        Routes::from(vec![Route::new(kind, "http", value, port)])
    }

    #[test]
    fn publish_spec_binds_the_lan_v4_unicast_address() {
        let routes = lan("lan_v4", "10.0.0.15", Some(21434));
        assert_eq!(routes.publish_spec(11434).unwrap(), "10.0.0.15:21434:11434");
        assert_eq!(
            lan("lan_v4", "10.0.0.15", None)
                .publish_spec(11434)
                .unwrap(),
            "10.0.0.15:11434:11434"
        );
    }

    #[test]
    fn publish_spec_refuses_wildcard_multicast_and_broadcast() {
        for (host, want) in [
            ("0.0.0.0", "Wildcard"),
            ("224.0.0.1", "NotUnicast"),
            ("255.255.255.255", "NotUnicast"),
            ("127.0.0.1", "LoopbackNotRequested"),
        ] {
            let err = lan("lan_v4", host, None).publish_spec(80).unwrap_err();
            assert!(format!("{err:?}").starts_with(want), "{host}: {err:?}");
        }
    }

    #[test]
    fn publish_spec_refuses_without_a_lan_route() {
        assert_eq!(
            Routes::new().publish_spec(80),
            Err(PublishError::NoLanRoute)
        );
        assert_eq!(
            lan("fqdn", "a.example.com", None).publish_spec(80),
            Err(PublishError::NoLanRoute)
        );
        assert_eq!(
            lan("lan_v4", "host.lan", None).publish_spec(80),
            Err(PublishError::NotAnIp("host.lan".into()))
        );
    }

    #[test]
    fn publish_spec_applies_the_same_rules_to_ipv6() {
        assert_eq!(
            lan("lan_v6", "fd00::15", None).publish_spec(80).unwrap(),
            "[fd00::15]:80:80"
        );
        assert_eq!(
            lan("lan_v6", "[fd00::15]", Some(8080))
                .publish_spec(80)
                .unwrap(),
            "[fd00::15]:8080:80"
        );
        for (host, want) in [
            ("::", "Wildcard"),
            ("ff02::1", "NotUnicast"),
            ("::1", "LoopbackNotRequested"),
        ] {
            let err = lan("lan_v6", host, None).publish_spec(80).unwrap_err();
            assert!(format!("{err:?}").starts_with(want), "{host}: {err:?}");
        }
    }

    #[test]
    fn loopback_is_allowed_only_when_asked_for() {
        assert_eq!(Routes::new().loopback_publish_spec(80), "127.0.0.1:80:80");
        let v6_loopback: IpAddr = "::1".parse().unwrap();
        assert_eq!(
            publish_bind(v6_loopback, PublishScope::Loopback),
            Ok(v6_loopback)
        );
        let lan_ip: IpAddr = "10.0.0.15".parse().unwrap();
        assert_eq!(
            publish_bind(lan_ip, PublishScope::Loopback),
            Err(PublishError::NotLoopback(lan_ip))
        );
    }

    #[test]
    fn bind_publish_makes_the_lan_address_explicit() {
        let routes = lan("lan_v4", "10.0.0.15", None);
        assert_eq!(
            routes.bind_publish("8096:8096").unwrap(),
            "10.0.0.15:8096:8096"
        );
        assert_eq!(routes.bind_publish("9000").unwrap(), "10.0.0.15:9000:9000");
        assert_eq!(
            routes.bind_publish("53:53/udp").unwrap(),
            "10.0.0.15:53:53/udp"
        );
        assert_eq!(
            routes.bind_publish("127.0.0.1:80:80").unwrap(),
            "127.0.0.1:80:80"
        );
        assert_eq!(
            routes.bind_publish("0.0.0.0:80:80"),
            Err(PublishError::Wildcard("0.0.0.0".parse().unwrap()))
        );
        assert_eq!(
            Routes::new().bind_publish("80:80"),
            Err(PublishError::NoLanRoute)
        );
        assert_eq!(
            lan("lan_v6", "fd00::15", None)
                .bind_publish("80:80")
                .unwrap(),
            "[fd00::15]:80:80"
        );
    }

    #[test]
    fn check_publish_requires_an_explicit_safe_address() {
        assert!(check_publish("10.0.0.15:80:80").is_ok());
        assert!(check_publish("[fd00::15]:80:80/tcp").is_ok());
        assert!(check_publish("127.0.0.1:80:80").is_ok());
        assert!(check_publish("[::1]:80:80").is_ok());
        assert_eq!(
            check_publish("80:80"),
            Err(PublishError::Unbound("80:80".into()))
        );
        assert!(matches!(
            check_publish("[::]:80:80"),
            Err(PublishError::Wildcard(_))
        ));
        assert!(matches!(
            check_publish("[::ffff:0.0.0.0]:80:80"),
            Err(PublishError::Wildcard(_))
        ));
        assert!(matches!(
            check_publish("8.8.8.8:80:80"),
            Err(PublishError::NotPrivate(_))
        ));
        assert!(matches!(
            check_publish("10.0.0.15:x:80"),
            Err(PublishError::Malformed(_))
        ));
        assert!(matches!(
            check_publish("10.0.0.15:80"),
            Err(PublishError::Malformed(_))
        ));
    }

    #[test]
    fn lan_scope_allows_only_private_addresses() {
        let v4 = |a, b, c, d| IpAddr::V4(Ipv4Addr::new(a, b, c, d));
        let private = [
            v4(10, 0, 0, 15),
            v4(172, 16, 0, 15),
            v4(192, 168, 0, 15),
            v4(100, 64, 0, 15),
            v4(100, 127, 0, 15),
            "fd00::15".parse().unwrap(),
            "fc00::15".parse().unwrap(),
        ];
        for ip in private {
            assert!(publish_bind(ip, PublishScope::Lan).is_ok(), "{ip}");
        }
        let public = [
            v4(8, 8, 8, 8),
            v4(100, 128, 0, 15),
            v4(172, 32, 0, 15),
            v4(169, 254, 0, 15),
            "fe80::15".parse().unwrap(),
            "2001:db8::15".parse().unwrap(),
        ];
        for ip in public {
            assert_eq!(
                publish_bind(ip, PublishScope::Lan),
                Err(PublishError::NotPrivate(ip)),
                "{ip}"
            );
        }
        let mapped: IpAddr = "::ffff:10.0.0.15".parse().unwrap();
        assert!(publish_bind(mapped, PublishScope::Lan).is_ok());
    }

    #[test]
    fn ipv4_mapped_ipv6_is_judged_as_its_ipv4_address() {
        for (host, want) in [
            ("::ffff:0.0.0.0", "Wildcard"),
            ("::ffff:127.0.0.1", "LoopbackNotRequested"),
            ("::ffff:255.255.255.255", "NotUnicast"),
        ] {
            let ip: IpAddr = host.parse().unwrap();
            let err = publish_bind(ip, PublishScope::Lan).unwrap_err();
            assert!(format!("{err:?}").starts_with(want), "{host}: {err:?}");
        }
        assert!(is_wildcard_bind("::ffff:0.0.0.0"));
        assert!(is_wildcard_bind("[::ffff:0.0.0.0]"));
    }

    #[test]
    fn wildcard_bind_detection() {
        for host in ["0.0.0.0", "::", "[::]", ""] {
            assert!(is_wildcard_bind(host), "{host}");
        }
        for host in ["10.0.0.15", "127.0.0.1", "::1", "fd00::15"] {
            assert!(!is_wildcard_bind(host), "{host}");
        }
    }

    #[test]
    fn base_url_with_port() {
        let r = Route::new("lan_v4", "http", "10.0.0.15", Some(8989));
        assert_eq!(r.base_url().as_deref(), Some("http://10.0.0.15:8989"));
    }

    #[test]
    fn base_url_no_port() {
        let r = Route::new("fqdn", "https", "sonarr.example.com", None);
        assert_eq!(r.base_url().as_deref(), Some("https://sonarr.example.com"));
    }

    #[test]
    fn base_url_ipv6_bracketed() {
        let r = Route::new("lan_v6", "http", "fd00::1", Some(80));
        assert_eq!(r.base_url().as_deref(), Some("http://[fd00::1]:80"));
    }

    #[test]
    fn schemeless_mesh_route_has_no_base_url() {
        let r = Route::mesh("lan_v4", "10.0.0.15", Some(7777));
        assert_eq!(r.base_url(), None);
    }

    #[test]
    fn serde_omits_none_and_defaults_enabled() {
        let json =
            serde_json::to_string(&Route::new("lan_v4", "http", "10.0.0.15", Some(80))).unwrap();
        // No null scheme/port noise; camelCase; enabled present.
        assert!(json.contains("\"kind\":\"lan_v4\""));
        assert!(json.contains("\"value\":\"10.0.0.15\""));
        assert!(!json.contains("lastSeenAt"));
        // Round-trips.
        let back: Route = serde_json::from_str(&json).unwrap();
        assert!(back.enabled);
    }

    #[test]
    fn routes_push_dedups_by_kind_and_value_preserving_priority() {
        let mut routes = Routes::new();
        routes.push(Route::new("lan_v4", "http", "10.0.0.5", Some(80)));
        // Same (kind, value) — dropped even though port differs (first wins).
        routes.push(Route::new("lan_v4", "https", "10.0.0.5", Some(443)));
        routes.push(Route::new("fqdn", "https", "x.example.com", None));
        assert_eq!(routes.len(), 2);
        assert_eq!(routes.primary().unwrap().scheme.as_deref(), Some("http"));
        assert_eq!(routes.find_kind("fqdn").unwrap().value, "x.example.com");
    }

    #[test]
    fn routes_primary_skips_disabled() {
        let routes = Routes::from(vec![
            Route {
                enabled: false,
                ..Route::new("lan_v4", "http", "10.0.0.5", Some(80))
            },
            Route::new("fqdn", "https", "x.example.com", None),
        ]);
        assert_eq!(routes.primary().unwrap().kind, "fqdn");
        assert_eq!(routes.enabled().count(), 1);
    }

    #[test]
    fn routes_serde_transparent_is_a_bare_array() {
        let routes = Routes::from(vec![Route::mesh("lan_v4", "10.0.0.5", None)]);
        let json = serde_json::to_string(&routes).unwrap();
        assert!(json.starts_with('['), "expected bare array, got {json}");
        let back: Routes = serde_json::from_str(&json).unwrap();
        assert_eq!(back, routes);
    }

    fn block_on<F: std::future::Future>(f: F) -> F::Output {
        let waker = std::task::Waker::noop();
        let mut cx = std::task::Context::from_waker(waker);
        let mut f = std::pin::pin!(f);
        loop {
            if let std::task::Poll::Ready(v) = f.as_mut().poll(&mut cx) {
                return v;
            }
        }
    }

    #[test]
    fn resolve_no_enabled_routes_errors() {
        let routes = vec![Route {
            enabled: false,
            ..Route::new("lan_v4", "http", "127.0.0.1", Some(1))
        }];
        assert!(block_on(resolve_reachable("none", &routes, |_| async { true })).is_err());
    }

    #[test]
    fn resolve_first_reachable_wins_and_is_cached() {
        let routes = vec![
            Route::new("lan_v4", "http", "10.0.0.1", Some(1)),
            Route::new("fqdn", "https", "x.example.com", None),
        ];
        let url = block_on(resolve_reachable("cache", &routes, |u| async move {
            u.starts_with("https")
        }))
        .unwrap();
        assert_eq!(url, "https://x.example.com");
        let probed = std::cell::RefCell::new(Vec::new());
        block_on(resolve_reachable("cache", &routes, |u| {
            probed.borrow_mut().push(u);
            async { true }
        }))
        .unwrap();
        assert_eq!(probed.borrow()[0], "https://x.example.com");
    }

    #[test]
    fn resolve_all_down_lists_tried_paths() {
        let routes = vec![
            Route::new("lan_v4", "http", "10.0.0.1", Some(1)),
            Route::new("fqdn", "https", "x.example.com", None),
        ];
        let err = block_on(resolve_reachable("down", &routes, |_| async { false }))
            .unwrap_err()
            .to_string();
        assert!(err.contains("lan_v4=http://10.0.0.1:1"), "got: {err}");
        assert!(err.contains("fqdn=https://x.example.com"), "got: {err}");
    }

    #[test]
    fn resolve_single_route_skips_the_probe() {
        let routes = vec![Route::new("lan_v4", "http", "10.0.0.1", Some(1))];
        let url = block_on(resolve_reachable("single", &routes, |_| async {
            panic!("a single route must not be probed")
        }))
        .unwrap();
        assert_eq!(url, "http://10.0.0.1:1");
    }

    #[cfg(feature = "http")]
    #[tokio::test(start_paused = true)]
    async fn probe_budget_excludes_a_slow_client_build() {
        let server = wiremock::MockServer::start().await;
        wiremock::Mock::given(wiremock::matchers::method("GET"))
            .respond_with(wiremock::ResponseTemplate::new(404))
            .mount(&server)
            .await;
        let (client, gate, done) = crate::http::gated_client(Some(PROBE_TIMEOUT * 10));
        let url = server.uri();
        let mut probe = std::pin::pin!(probe_with(&client, &url, false));
        let poll = |cx: &mut std::task::Context<'_>| {
            std::task::Poll::Ready(probe.as_mut().poll(cx).is_pending())
        };
        let mut poll = poll;
        assert!(std::future::poll_fn(&mut poll).await, "build is gated");
        tokio::time::advance(PROBE_TIMEOUT * 2).await;
        assert!(
            std::future::poll_fn(&mut poll).await,
            "a build outlasting the probe budget is still awaited"
        );
        gate.send(()).unwrap();
        done.notified().await;
        tokio::time::resume();
        assert!(probe.await);
    }
}
