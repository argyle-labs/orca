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
        let (ip, port) = self.lan_bind()?;
        Ok(publish_spec_for(
            ip,
            Some(PortSpan::single(port.unwrap_or(container_port))),
            PortSpan::single(container_port),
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

    /// `specs` (`[ip:]host_port:container_port[/proto]`, or a bare container
    /// port) with every bind address made explicit. A spec that names an
    /// address keeps it once [`check_publish`] accepts it; one that does not is
    /// bound to this set's LAN address, never to every interface.
    ///
    /// The `lan_v4` route's port pins the host port of the PRIMARY (first)
    /// spec only. Every other spec keeps its own host port, and a bare
    /// container port gets a runtime-chosen one.
    pub fn bind_publishes(&self, specs: &[String]) -> Result<Vec<String>, PublishError> {
        specs
            .iter()
            .enumerate()
            .map(|(i, spec)| self.bind_publish(spec, i == 0))
            .collect()
    }

    fn bind_publish(&self, spec: &str, primary: bool) -> Result<String, PublishError> {
        let parts = parse_publish(spec)?;
        if parts.ip.is_some() {
            check_publish(spec)?;
            return Ok(spec.trim().to_string());
        }
        let (ip, route_port) = self.lan_bind()?;
        let pinned = route_port
            .filter(|_| primary && parts.container.width() == 0)
            .map(PortSpan::single);
        Ok(format!(
            "{}{}",
            publish_spec_for(ip, pinned.or(parts.host), parts.container),
            parts.protocol
        ))
    }

    /// The loopback-only publish spec, for a service that is reached solely
    /// from its own host and asks for that explicitly.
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

/// A port or an inclusive port range (`8000-8010`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct PortSpan {
    first: u16,
    last: u16,
}

impl PortSpan {
    fn single(port: u16) -> Self {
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

    fn width(self) -> u16 {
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

/// True when `host_ip` is an unspecified address (`0.0.0.0`, `::`), which binds
/// every interface. An empty or unparseable address is not a confirmed wildcard.
pub fn is_wildcard_bind(host_ip: &str) -> bool {
    host_ip
        .trim()
        .trim_matches(['[', ']'])
        .parse::<IpAddr>()
        .is_ok_and(|ip| ip.to_canonical().is_unspecified())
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
        let bind = |routes: &Routes, specs: &[&str]| {
            routes.bind_publishes(&specs.iter().map(|s| s.to_string()).collect::<Vec<_>>())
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
            bind(&Routes::new(), &["80:80"]),
            Err(PublishError::NoLanRoute)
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
            .map(|s| s.to_string())
            .collect();
        assert_eq!(
            routes.bind_publishes(&specs).unwrap(),
            vec![
                "10.0.0.15:18096:8096",
                "10.0.0.15:8920:8920",
                "10.0.0.15::1900"
            ]
        );
        let bare: Vec<String> = vec!["8096".into()];
        assert_eq!(
            routes.bind_publishes(&bare).unwrap(),
            vec!["10.0.0.15:18096:8096"]
        );
    }

    #[test]
    fn port_ranges_parse_and_must_match_in_width() {
        let routes = lan("lan_v4", "10.0.0.15", None);
        assert_eq!(
            routes
                .bind_publish("6881-6889:6881-6889/udp", true)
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
        for host in ["0.0.0.0", "::", "[::]"] {
            assert!(is_wildcard_bind(host), "{host}");
        }
        for host in ["", "10.0.0.15", "127.0.0.1", "::1", "fd00::15"] {
            assert!(!is_wildcard_bind(host), "{host}");
        }
    }
}
