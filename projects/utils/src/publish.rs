//! Where a workload's published ports may bind.
//!
//! A bare `host_port:container_port` publish binds every host interface, so
//! every core publish path resolves an explicit bind address here and refuses
//! the ones that would widen exposure.

use std::net::{IpAddr, Ipv4Addr};

use crate::route::Routes;

impl Routes {
    /// The `host_ip:host_port:container_port` publish spec for a workload,
    /// bound to the member's `lan_v4` address (else `lan_v6`). A bare
    /// `host_port:container_port` binds every host interface, so this never
    /// widens: no usable LAN route is an error, not a wildcard.
    pub fn publish_spec(&self, container_port: u16) -> Result<String, PublishError> {
        let (ip, port) = self.lan_bind(&Self::new())?;
        Ok(publish_spec_for(
            ip,
            Some(PortSpan::single(port.unwrap_or(container_port))),
            PortSpan::single(container_port),
        ))
    }

    /// The validated LAN bind address and the port its route pins, if any.
    /// When this set names no LAN IP (no `lan_v4`/`lan_v6` route, or one that
    /// is a hostname), the target host's own LAN address from
    /// `host_addresses` stands in.
    fn lan_bind(&self, host_addresses: &Self) -> Result<(IpAddr, Option<u16>), PublishError> {
        let route = self
            .find_kind("lan_v4")
            .or_else(|| self.find_kind("lan_v6"));
        let port = route.and_then(|r| r.port);
        match route.map(|r| r.value.trim_matches(['[', ']']).parse::<IpAddr>()) {
            Some(Ok(ip)) => Ok((publish_bind(ip, PublishScope::Lan)?, port)),
            missing_or_hostname => host_lan(host_addresses)
                .map(|ip| (ip, port))
                .ok_or_else(|| match (missing_or_hostname, route) {
                    (Some(Err(_)), Some(r)) => PublishError::NotAnIp(r.value.clone()),
                    _ => PublishError::NoLanRoute,
                }),
        }
    }

    /// `specs` (`[ip:]host_port:container_port[/proto]`, or a bare container
    /// port) with every bind address made explicit. A spec that names an
    /// address keeps it once [`check_publish`] accepts it; one that does not is
    /// bound to this set's LAN address, never to every interface. Every
    /// non-loopback address must be one of `host_addresses`, the target host's
    /// own interface addresses.
    ///
    /// The `lan_v4` route's port pins the host port of the PRIMARY (first)
    /// spec only. Every other spec keeps its own host port, and a bare
    /// container port gets a runtime-chosen one.
    pub fn bind_publishes(
        &self,
        specs: &[String],
        host_addresses: &Self,
    ) -> Result<Vec<String>, PublishError> {
        specs
            .iter()
            .enumerate()
            .map(|(i, spec)| self.bind_publish(spec, i == 0, Some(host_addresses)))
            .collect()
    }

    /// [`Self::bind_publishes`] for a known target host whose addresses the
    /// mesh cache does not hold. Only this set's explicit `lan_v4`/`lan_v6`
    /// route IP may bind, unverified; a spec naming any non-loopback address,
    /// or no route IP at all, is [`PublishError::HostAddressesUnknown`].
    pub fn bind_publishes_unverified(&self, specs: &[String]) -> Result<Vec<String>, PublishError> {
        specs
            .iter()
            .enumerate()
            .map(|(i, spec)| self.bind_publish(spec, i == 0, None))
            .collect()
    }

    fn bind_publish(
        &self,
        spec: &str,
        primary: bool,
        host_addresses: Option<&Self>,
    ) -> Result<String, PublishError> {
        let parts = parse_publish(spec)?;
        let Some(host_addresses) = host_addresses else {
            if let Some(ip) = parts.ip {
                check_publish(spec)?;
                if !ip.to_canonical().is_loopback() {
                    return Err(PublishError::HostAddressesUnknown);
                }
                return Ok(spec.trim().to_owned());
            }
            self.explicit_lan_ip()
                .ok_or(PublishError::HostAddressesUnknown)?;
            let (ip, route_port) = self.lan_bind(&Self::new())?;
            return Ok(bound_spec(ip, route_port, primary, &parts));
        };
        let own = addresses(host_addresses);
        let owned = |ip: IpAddr| {
            let ip = ip.to_canonical();
            (ip.is_loopback() || own.contains(&ip))
                .then_some(ip)
                .ok_or(PublishError::NotOwnAddress(ip))
        };
        if let Some(ip) = parts.ip {
            check_publish(spec)?;
            owned(ip)?;
            return Ok(spec.trim().to_owned());
        }
        let (ip, route_port) = self.lan_bind(host_addresses)?;
        owned(ip)?;
        Ok(bound_spec(ip, route_port, primary, &parts))
    }

    /// The IP a `lan_v4` (else `lan_v6`) route names, when it names one.
    fn explicit_lan_ip(&self) -> Option<IpAddr> {
        self.find_kind("lan_v4")
            .or_else(|| self.find_kind("lan_v6"))
            .and_then(|r| r.value.trim_matches(['[', ']']).parse().ok())
    }

    /// The loopback-only publish spec, for a service that is reached solely
    /// from its own host and asks for that explicitly.
    #[must_use]
    pub fn loopback_publish_spec(&self, container_port: u16) -> String {
        publish_spec_for(
            IpAddr::V4(Ipv4Addr::LOCALHOST),
            Some(PortSpan::single(self.publish_port(container_port))),
            PortSpan::single(container_port),
        )
    }
}

/// Where a published port may bind.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PublishScope {
    /// RFC 1918 or IPv6 ULA, outside the overlay ranges.
    Lan,
    /// CGNAT `100.64.0.0/10` or the Tailscale ULA /48 ([`TAILSCALE_ULA`]).
    Overlay,
    Loopback,
}

/// The first three segments of Tailscale's ULA /48.
pub const TAILSCALE_ULA: [u16; 3] = [0xfd7a, 0x115c, 0xa1e0];

/// The scope `ip` belongs to, or `None` for an address no publish may use
/// (public, link-local, unspecified, multicast, broadcast).
#[must_use]
pub fn scope_of(ip: IpAddr) -> Option<PublishScope> {
    let ip = ip.to_canonical();
    if ip.is_loopback() {
        return Some(PublishScope::Loopback);
    }
    match ip {
        IpAddr::V4(v4) => {
            let [a, b, ..] = v4.octets();
            if a == 100 && (b & 0xc0) == 64 {
                Some(PublishScope::Overlay)
            } else {
                v4.is_private().then_some(PublishScope::Lan)
            }
        }
        IpAddr::V6(v6) => {
            let seg = v6.segments();
            if seg[..3] == TAILSCALE_ULA {
                Some(PublishScope::Overlay)
            } else {
                ((seg[0] & 0xfe00) == 0xfc00).then_some(PublishScope::Lan)
            }
        }
    }
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum PublishError {
    #[error(
        "no LAN address to publish on: the target host reports none; pass \
         `--route lan_v4:<scheme>://<ip>:<port>`"
    )]
    NoLanRoute,
    #[error(
        "LAN route host `{0}` is not an IP address and the target host reports no LAN \
         address; pass `--route lan_v4:<scheme>://<ip>:<port>`"
    )]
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
    #[error("refusing to publish on overlay address `{0}` without an explicit overlay scope")]
    OverlayNotRequested(IpAddr),
    #[error("refusing to publish on `{0}`: an overlay scope needs a CGNAT or Tailscale address")]
    NotOverlay(IpAddr),
    #[error(
        "the mesh address cache holds no addresses for the target host, so no bind \
         address can be chosen; run `host.refresh` on that host, or pass \
         `--route lan_v4:<scheme>://<ip>:<port>`"
    )]
    HostAddressesUnknown,
    #[error("refusing to publish on `{0}`: it is not an address of the target host")]
    NotOwnAddress(IpAddr),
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
    match (scope, scope_of(ip)) {
        (want, Some(have)) if want == have => Ok(ip),
        (PublishScope::Loopback, _) => Err(PublishError::NotLoopback(ip)),
        (PublishScope::Overlay, _) => Err(PublishError::NotOverlay(ip)),
        (PublishScope::Lan, Some(PublishScope::Loopback)) => {
            Err(PublishError::LoopbackNotRequested(ip))
        }
        (PublishScope::Lan, Some(PublishScope::Overlay)) => {
            Err(PublishError::OverlayNotRequested(ip))
        }
        (PublishScope::Lan, _) => Err(PublishError::NotPrivate(ip)),
    }
}

/// A port or an inclusive port range (`8000-8010`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct PortSpan {
    first: u16,
    last: u16,
}

impl PortSpan {
    const fn single(port: u16) -> Self {
        Self {
            first: port,
            last: port,
        }
    }

    fn parse(text: &str) -> Option<Self> {
        let (first, last) = text.split_once('-').unwrap_or((text, text));
        let span = Self {
            first: first.parse().ok()?,
            last: last.parse().ok()?,
        };
        (span.first <= span.last).then_some(span)
    }

    const fn width(self) -> u16 {
        self.last - self.first
    }
}

impl std::fmt::Display for PortSpan {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.first == self.last {
            write!(f, "{}", self.first)
        } else {
            write!(f, "{}-{}", self.first, self.last)
        }
    }
}

struct PublishParts {
    ip: Option<IpAddr>,
    host: Option<PortSpan>,
    container: PortSpan,
    protocol: String,
}

fn parse_publish(spec: &str) -> Result<PublishParts, PublishError> {
    let malformed = || PublishError::Malformed(spec.to_owned());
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
    let (host, container) = match ports.split_once(':') {
        Some(("", c)) => (None, c),
        Some((h, c)) => (Some(PortSpan::parse(h).ok_or_else(malformed)?), c),
        None if ip.is_none() => (None, ports),
        None => return Err(malformed()),
    };
    let container = PortSpan::parse(container).ok_or_else(malformed)?;
    if host.is_some_and(|h| h.width() != container.width()) {
        return Err(malformed());
    }
    Ok(PublishParts {
        ip,
        host,
        container,
        protocol,
    })
}

/// Accept `spec` only when it names its bind address and that address passes
/// [`publish_bind`]. Naming a loopback or overlay address literally is the
/// explicit request for that scope; anything else must be a private LAN
/// address.
pub fn check_publish(spec: &str) -> Result<(), PublishError> {
    let ip = parse_publish(spec)?
        .ip
        .ok_or_else(|| PublishError::Unbound(spec.trim().to_owned()))?;
    publish_bind(ip, scope_of(ip).unwrap_or(PublishScope::Lan)).map(|_| ())
}

/// A `127.0.0.1` twin of every non-loopback spec in `bound` (same ports and
/// protocol), for a service whose same-host clients (a reverse proxy
/// upstream) dial loopback.
pub fn loopback_twins(bound: &[String]) -> Result<Vec<String>, PublishError> {
    let mut twins = Vec::new();
    for spec in bound {
        let parts = parse_publish(spec)?;
        if parts.ip.is_some_and(|ip| ip.to_canonical().is_loopback()) {
            continue;
        }
        let twin = format!(
            "{}{}",
            publish_spec_for(IpAddr::V4(Ipv4Addr::LOCALHOST), parts.host, parts.container),
            parts.protocol
        );
        if !bound.contains(&twin) && !twins.contains(&twin) {
            twins.push(twin);
        }
    }
    Ok(twins)
}

/// The host's first LAN-scope address, `lan_v4` before `lan_v6`.
fn host_lan(host_addresses: &Routes) -> Option<IpAddr> {
    ["lan_v4", "lan_v6"].iter().find_map(|kind| {
        host_addresses
            .iter()
            .filter(|r| r.kind == *kind)
            .filter_map(|r| r.value.trim_matches(['[', ']']).parse::<IpAddr>().ok())
            .find(|ip| scope_of(*ip) == Some(PublishScope::Lan))
    })
}

/// The parseable IP addresses among `routes`' values.
fn addresses(routes: &Routes) -> Vec<IpAddr> {
    routes
        .iter()
        .filter_map(|r| r.value.trim_matches(['[', ']']).parse::<IpAddr>().ok())
        .map(|ip| ip.to_canonical())
        .collect()
}

/// True when `host_ip` is an unspecified address (`0.0.0.0`, `::`), which binds
/// every interface. An empty or unparseable address is not a confirmed wildcard.
#[must_use]
pub fn is_wildcard_bind(host_ip: &str) -> bool {
    host_ip
        .trim()
        .trim_matches(['[', ']'])
        .parse::<IpAddr>()
        .is_ok_and(|ip| ip.to_canonical().is_unspecified())
}

fn bound_spec(ip: IpAddr, route_port: Option<u16>, primary: bool, parts: &PublishParts) -> String {
    let pinned = route_port
        .filter(|_| primary && parts.container.width() == 0)
        .map(PortSpan::single);
    format!(
        "{}{}",
        publish_spec_for(ip, pinned.or(parts.host), parts.container),
        parts.protocol
    )
}

fn publish_spec_for(ip: IpAddr, host: Option<PortSpan>, container: PortSpan) -> String {
    let host = host.map(|h| h.to_string()).unwrap_or_default();
    match ip {
        IpAddr::V4(v4) => format!("{v4}:{host}:{container}"),
        IpAddr::V6(v6) => format!("[{v6}]:{host}:{container}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::route::Route;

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
    fn bind_publishes_makes_the_lan_address_explicit() {
        let own = lan("lan_v4", "10.0.0.15", None);
        let bind = |routes: &Routes, specs: &[&str]| {
            let mut host = own.clone();
            host.push(Route::new("lan_v6", "http", "fd00::15", None));
            routes.bind_publishes(
                &specs.iter().map(ToString::to_string).collect::<Vec<_>>(),
                &host,
            )
        };
        let routes = lan("lan_v4", "10.0.0.15", None);
        assert_eq!(
            bind(
                &routes,
                &["8096:8096", "9000", "53:53/udp", "127.0.0.1:80:80"]
            )
            .unwrap(),
            vec![
                "10.0.0.15:8096:8096",
                "10.0.0.15::9000",
                "10.0.0.15:53:53/udp",
                "127.0.0.1:80:80",
            ]
        );
        assert_eq!(
            bind(&routes, &["0.0.0.0:80:80"]),
            Err(PublishError::Wildcard("0.0.0.0".parse().unwrap()))
        );
        assert_eq!(
            bind(&lan("lan_v6", "fd00::15", None), &["80:80"]).unwrap(),
            vec!["[fd00::15]:80:80"]
        );
    }

    #[test]
    fn the_route_port_pins_only_the_primary_publish() {
        let routes = lan("lan_v4", "10.0.0.15", Some(18096));
        let specs: Vec<String> = ["8096:8096", "8920:8920", "1900"]
            .iter()
            .map(ToString::to_string)
            .collect();
        assert_eq!(
            routes.bind_publishes(&specs, &routes).unwrap(),
            vec![
                "10.0.0.15:18096:8096",
                "10.0.0.15:8920:8920",
                "10.0.0.15::1900"
            ]
        );
        let bare: Vec<String> = vec!["8096".into()];
        assert_eq!(
            routes.bind_publishes(&bare, &routes).unwrap(),
            vec!["10.0.0.15:18096:8096"]
        );
    }

    #[test]
    fn port_ranges_parse_and_must_match_in_width() {
        let routes = lan("lan_v4", "10.0.0.15", None);
        assert_eq!(
            routes
                .bind_publish("6881-6889:6881-6889/udp", true, Some(&routes))
                .unwrap(),
            "10.0.0.15:6881-6889:6881-6889/udp"
        );
        assert!(check_publish("10.0.0.15:7000-7002:8000-8002").is_ok());
        assert!(check_publish("10.0.0.15::8000-8002").is_ok());
        for bad in [
            "10.0.0.15:7000-7003:8000-8002",
            "10.0.0.15:7002-7000:8000-8002",
            "10.0.0.15:7000-:8000",
        ] {
            assert!(
                matches!(check_publish(bad), Err(PublishError::Malformed(_))),
                "{bad}"
            );
        }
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
    fn overlay_addresses_need_their_own_scope() {
        let v4 = |a, b, c, d| IpAddr::V4(Ipv4Addr::new(a, b, c, d));
        let overlay = [
            v4(100, 64, 0, 15),
            v4(100, 127, 0, 15),
            IpAddr::V6(std::net::Ipv6Addr::new(
                TAILSCALE_ULA[0],
                TAILSCALE_ULA[1],
                TAILSCALE_ULA[2],
                0,
                0,
                0,
                0,
                0x15,
            )),
        ];
        for ip in overlay {
            assert_eq!(scope_of(ip), Some(PublishScope::Overlay), "{ip}");
            assert_eq!(
                publish_bind(ip, PublishScope::Lan),
                Err(PublishError::OverlayNotRequested(ip)),
                "{ip}"
            );
            assert_eq!(publish_bind(ip, PublishScope::Overlay), Ok(ip));
        }
        let lan_ip = v4(10, 0, 0, 15);
        assert_eq!(
            publish_bind(lan_ip, PublishScope::Overlay),
            Err(PublishError::NotOverlay(lan_ip))
        );
        assert_eq!(
            lan("lan_v4", "100.64.0.15", None).publish_spec(80),
            Err(PublishError::OverlayNotRequested(v4(100, 64, 0, 15)))
        );
        assert!(check_publish("100.64.0.15:80:80").is_ok());
    }

    #[test]
    fn a_missing_lan_route_falls_back_to_the_host_lan_address() {
        let mut host = lan("tailscale_v4", "100.64.0.15", None);
        host.push(Route::new("lan_v6", "http", "fd00::15", None));
        host.push(Route::new("lan_v4", "http", "10.0.0.15", None));
        let specs = vec!["8096:8096".to_owned()];
        let want = vec!["10.0.0.15:8096:8096".to_owned()];
        assert_eq!(Routes::new().bind_publishes(&specs, &host).unwrap(), want);
        let by_name = lan("lan_v4", "jellyfin.lan", Some(18096));
        assert_eq!(
            by_name.bind_publishes(&specs, &host).unwrap(),
            vec!["10.0.0.15:18096:8096".to_owned()]
        );
        let only_overlay = lan("tailscale_v4", "100.64.0.15", None);
        let err = Routes::new()
            .bind_publishes(&specs, &only_overlay)
            .unwrap_err();
        assert_eq!(err, PublishError::NoLanRoute);
        assert!(err.to_string().contains("--route lan_v4:"), "{err}");
        let err = by_name.bind_publishes(&specs, &Routes::new()).unwrap_err();
        assert!(err.to_string().contains("--route lan_v4:"), "{err}");
    }

    #[test]
    fn an_uncached_member_binds_only_its_explicit_route_ip_unverified() {
        let specs = |s: &str| vec![s.to_owned()];
        let routes = lan("lan_v4", "10.0.0.15", Some(18096));
        assert_eq!(
            routes.bind_publishes_unverified(&specs("8096")).unwrap(),
            specs("10.0.0.15:18096:8096")
        );
        assert_eq!(
            routes
                .bind_publishes_unverified(&specs("127.0.0.1:80:80"))
                .unwrap(),
            specs("127.0.0.1:80:80")
        );
        assert_eq!(
            routes.bind_publishes_unverified(&specs("10.0.0.16:80:80")),
            Err(PublishError::HostAddressesUnknown)
        );
        assert_eq!(
            routes.bind_publishes_unverified(&specs("10.0.0.15:80:80")),
            Err(PublishError::HostAddressesUnknown)
        );
        let err = lan("lan_v4", "jellyfin.lan", None)
            .bind_publishes_unverified(&specs("80:80"))
            .unwrap_err();
        assert_eq!(err, PublishError::HostAddressesUnknown);
        assert!(err.to_string().contains("host.refresh"), "{err}");
        assert_eq!(
            lan("lan_v4", "8.8.8.8", None).bind_publishes_unverified(&specs("80:80")),
            Err(PublishError::NotPrivate("8.8.8.8".parse().unwrap()))
        );
        assert_eq!(
            routes.bind_publishes_unverified(&specs("0.0.0.0:80:80")),
            Err(PublishError::Wildcard("0.0.0.0".parse().unwrap()))
        );
    }

    #[test]
    fn loopback_twins_mirror_each_lan_publish_on_loopback() {
        let bound: Vec<String> = [
            "10.0.0.15:8096:8096",
            "10.0.0.15::1900/udp",
            "127.0.0.1:9000:9000",
            "[fd00::15]:8920:8920",
        ]
        .iter()
        .map(ToString::to_string)
        .collect();
        assert_eq!(
            loopback_twins(&bound).unwrap(),
            vec![
                "127.0.0.1:8096:8096",
                "127.0.0.1::1900/udp",
                "127.0.0.1:8920:8920"
            ]
        );
        let already: Vec<String> = vec!["10.0.0.15:80:80".into(), "127.0.0.1:80:80".into()];
        assert!(loopback_twins(&already).unwrap().is_empty());
    }

    #[test]
    fn the_bind_address_must_belong_to_the_target_host() {
        let routes = lan("lan_v4", "10.0.0.15", None);
        let elsewhere = lan("lan_v4", "10.0.0.16", None);
        let specs = |s: &str| vec![s.to_owned()];
        let ip: IpAddr = "10.0.0.15".parse().unwrap();
        assert_eq!(
            routes.bind_publishes(&specs("80:80"), &elsewhere),
            Err(PublishError::NotOwnAddress(ip))
        );
        assert_eq!(
            routes.bind_publishes(&specs("10.0.0.15:80:80"), &Routes::new()),
            Err(PublishError::NotOwnAddress(ip))
        );
        assert_eq!(
            routes
                .bind_publishes(&specs("127.0.0.1:80:80"), &Routes::new())
                .unwrap(),
            specs("127.0.0.1:80:80")
        );
        assert!(routes.bind_publishes(&specs("80:80"), &routes).is_ok());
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
        for host in ["0.0.0.0", "::", "[::]"] {
            assert!(is_wildcard_bind(host), "{host}");
        }
        for host in ["", "10.0.0.15", "127.0.0.1", "::1", "fd00::15"] {
            assert!(!is_wildcard_bind(host), "{host}");
        }
    }
}
