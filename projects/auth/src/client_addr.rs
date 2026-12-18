//! Who a web request came from, for throttling and audit, and the
//! `web.trusted_proxies` setting that decides when `X-Forwarded-For` counts.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};

use anyhow::{Result, bail};
use derive_tool::orca_tool;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

pub const TRUSTED_PROXIES_SETTING: &str = "web.trusted_proxies";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ProxyEntry {
    V4 { base: u32, prefix: u8 },
    V6 { base: u128, prefix: u8 },
}

fn v4_mask(prefix: u8) -> u32 {
    if prefix == 0 {
        0
    } else {
        u32::MAX << (32 - prefix)
    }
}

fn v6_mask(prefix: u8) -> u128 {
    if prefix == 0 {
        0
    } else {
        u128::MAX << (128 - prefix)
    }
}

/// Shortest prefixes accepted: anything wider trusts a large share of the
/// internet to name its own client address.
const MIN_V4_PREFIX: u8 = 8;
const MIN_V6_PREFIX: u8 = 32;

/// Loopback, RFC 1918, CGNAT and link-local IPv4; loopback, ULA and
/// link-local IPv6. Ranges outside these need the explicit public opt-in.
const PRIVATE_V4: &[(u32, u8)] = &[
    (0x7f00_0000, 8),
    (0x0a00_0000, 8),
    (0xac10_0000, 12),
    (0xc0a8_0000, 16),
    (0x6440_0000, 10),
    (0xa9fe_0000, 16),
];
const PRIVATE_V6: &[(u128, u8)] = &[(1, 128), (0xfc00 << 112, 7), (0xfe80 << 112, 10)];

impl ProxyEntry {
    /// An address or CIDR range. An IPv4-mapped IPv6 entry must be /96 or
    /// longer and is stored as the IPv4 range it covers.
    fn parse(raw: &str) -> Result<Self> {
        let raw = raw.trim();
        let (addr, prefix) = match raw.split_once('/') {
            Some((a, p)) => (a, Some(p)),
            None => (raw, None),
        };
        let Ok(ip) = addr.parse::<IpAddr>() else {
            bail!("'{raw}' is not an IP address or CIDR range");
        };
        let prefix: Option<u8> = match prefix {
            Some(p) => Some(
                p.parse()
                    .map_err(|_| anyhow::anyhow!("'{raw}' has a bad prefix length"))?,
            ),
            None => None,
        };
        match ip {
            IpAddr::V4(v4) => Self::v4(v4, prefix.unwrap_or(32), raw),
            IpAddr::V6(v6) => {
                let prefix = prefix.unwrap_or(128);
                if prefix > 128 {
                    bail!("'{raw}' has a bad prefix length");
                }
                match v6.to_ipv4_mapped() {
                    Some(v4) if prefix >= 96 => Self::v4(v4, prefix - 96, raw),
                    Some(_) => bail!(
                        "'{raw}' is an IPv4-mapped range shorter than /96; write the IPv4 range instead"
                    ),
                    None if prefix < MIN_V6_PREFIX => {
                        bail!("'{raw}' is wider than /{MIN_V6_PREFIX}")
                    }
                    None => Ok(ProxyEntry::V6 {
                        base: u128::from(v6) & v6_mask(prefix),
                        prefix,
                    }),
                }
            }
        }
    }

    fn v4(v4: Ipv4Addr, prefix: u8, raw: &str) -> Result<Self> {
        if prefix > 32 {
            bail!("'{raw}' has a bad prefix length");
        }
        if prefix < MIN_V4_PREFIX {
            bail!("'{raw}' is wider than /{MIN_V4_PREFIX}");
        }
        Ok(ProxyEntry::V4 {
            base: u32::from(v4) & v4_mask(prefix),
            prefix,
        })
    }

    fn is_private(&self) -> bool {
        match *self {
            ProxyEntry::V4 { base, prefix } => PRIVATE_V4
                .iter()
                .any(|&(net, len)| prefix >= len && base & v4_mask(len) == net),
            ProxyEntry::V6 { base, prefix } => PRIVATE_V6
                .iter()
                .any(|&(net, len)| prefix >= len && base & v6_mask(len) == net),
        }
    }

    fn contains(&self, ip: IpAddr) -> bool {
        match (self, ip.to_canonical()) {
            (ProxyEntry::V4 { base, prefix }, IpAddr::V4(v4)) => {
                u32::from(v4) & v4_mask(*prefix) == *base
            }
            (ProxyEntry::V6 { base, prefix }, IpAddr::V6(v6)) => {
                u128::from(v6) & v6_mask(*prefix) == *base
            }
            _ => false,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TrustedProxies(Vec<ProxyEntry>);

impl TrustedProxies {
    /// Comma-separated addresses and CIDR ranges. One bad entry refuses the
    /// whole value.
    pub fn parse(value: &str) -> Result<Self> {
        value
            .split(',')
            .map(str::trim)
            .filter(|e| !e.is_empty())
            .map(ProxyEntry::parse)
            .collect::<Result<Vec<_>>>()
            .map(TrustedProxies)
    }

    /// The stored setting. A value that no longer parses trusts nothing.
    pub fn load(conn: &db::Conn) -> Self {
        let raw = db::settings::get(conn, TRUSTED_PROXIES_SETTING)
            .ok()
            .flatten()
            .unwrap_or_default();
        Self::parse(&raw).unwrap_or_else(|e| {
            tracing::warn!(target: "audit", error = %e, "web.trusted_proxies unreadable; trusting no proxy");
            Self::default()
        })
    }

    /// Whether any entry reaches outside private, loopback or link-local space.
    pub fn covers_public_space(&self) -> bool {
        self.0.iter().any(|e| !e.is_private())
    }

    pub fn contains(&self, ip: IpAddr) -> bool {
        self.0.iter().any(|e| e.contains(ip))
    }
}

/// The throttle bucket for one client: an IPv4 address, or the /64 an IPv6
/// client sits in, since one host commonly holds a whole /64.
pub fn throttle_key(ip: IpAddr) -> String {
    match ip.to_canonical() {
        IpAddr::V4(v4) => v4.to_string(),
        IpAddr::V6(v6) => format!("{}/64", Ipv6Addr::from(u128::from(v6) & v6_mask(64))),
    }
}

/// A hop as a proxy writes it: bare, `addr:port`, `[v6]` or `[v6]:port`.
fn parse_hop(hop: &str) -> Option<IpAddr> {
    let hop = hop.trim();
    hop.parse::<IpAddr>()
        .ok()
        .or_else(|| hop.parse::<SocketAddr>().ok().map(|s| s.ip()))
        .or_else(|| {
            hop.strip_prefix('[')?
                .strip_suffix(']')?
                .parse::<IpAddr>()
                .ok()
        })
        .map(|ip| ip.to_canonical())
}

/// Throttle key for a request. The TCP peer, unless the peer is a trusted
/// proxy: then `X-Forwarded-For` is walked right to left past trusted hops,
/// and the first other hop is the client. A hop that does not parse stops the
/// walk and the peer is used; nothing further left is ever trusted.
pub fn client_key<'a>(
    peer: IpAddr,
    forwarded_for: impl Iterator<Item = &'a str>,
    trusted: &TrustedProxies,
) -> String {
    let peer = peer.to_canonical();
    if !trusted.contains(peer) {
        return throttle_key(peer);
    }
    let hops: Vec<&str> = forwarded_for.flat_map(|v| v.split(',')).collect();
    for hop in hops.into_iter().rev() {
        match parse_hop(hop) {
            Some(ip) if trusted.contains(ip) => continue,
            Some(ip) => return throttle_key(ip),
            None => return throttle_key(peer),
        }
    }
    throttle_key(peer)
}

// ── Verbs ───────────────────────────────────────────────────────────────────

#[derive(clap::Args, Serialize, Deserialize, JsonSchema)]
pub struct TrustedProxiesDetailArgs {}

#[derive::snake_aliases]
#[derive(clap::Args, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct TrustedProxiesUpdateArgs {
    #[arg(long)]
    #[schemars(
        description = "Comma-separated proxy addresses or CIDR ranges whose `X-Forwarded-For` is believed. Empty trusts no proxy."
    )]
    #[arg(
        help = "Comma-separated proxy addresses or CIDR ranges whose `X-Forwarded-For` is believed. Empty trusts no proxy."
    )]
    pub value: String,
    #[arg(long)]
    #[serde(default)]
    #[schemars(
        description = "Required when any entry lies outside private, loopback or link-local space. Recorded in the audit log."
    )]
    #[arg(
        help = "Required when any entry lies outside private, loopback or link-local space. Recorded in the audit log."
    )]
    pub allow_public: bool,
}

#[derive(Serialize, Deserialize, JsonSchema)]
pub struct TrustedProxiesReport {
    pub value: String,
}

fn normalized(value: &str) -> String {
    value
        .split(',')
        .map(str::trim)
        .filter(|e| !e.is_empty())
        .collect::<Vec<_>>()
        .join(",")
}

#[orca_tool(
    domain = "auth.trusted_proxies",
    verb = "detail",
    role = "admin",
    description = "Proxies whose `X-Forwarded-For` the web sign-in routes believe."
)]
async fn auth_trusted_proxies_detail(
    _args: TrustedProxiesDetailArgs,
    _ctx: &contract::ToolCtx,
) -> anyhow::Result<TrustedProxiesReport> {
    let conn = db::open_default()?;
    Ok(TrustedProxiesReport {
        value: db::settings::get(&conn, TRUSTED_PROXIES_SETTING)?.unwrap_or_default(),
    })
}

#[orca_tool(
    domain = "auth.trusted_proxies",
    verb = "update",
    role = "admin",
    risk = "high",
    execute_gated = true,
    data_mutation = false,
    description = "[MUTATES STATE] Replace the proxies whose `X-Forwarded-For` the web sign-in routes believe. Every entry must be an IP address or CIDR range no wider than /8 (IPv4) or /32 (IPv6), and public addresses need `allow_public`, or nothing is changed."
)]
async fn auth_trusted_proxies_update(
    args: TrustedProxiesUpdateArgs,
    ctx: &contract::ToolCtx,
) -> anyhow::Result<TrustedProxiesReport> {
    let parsed = TrustedProxies::parse(&args.value)?;
    if parsed.covers_public_space() && !args.allow_public {
        bail!("an entry covers public address space; pass allow_public to trust it");
    }
    let value = normalized(&args.value);
    let conn = db::open_default()?;
    let old = db::settings::get(&conn, TRUSTED_PROXIES_SETTING)?.unwrap_or_default();
    db::settings::set(&conn, TRUSTED_PROXIES_SETTING, &value)?;
    let caller = ctx.relay_caller().map(|c| c.username).unwrap_or_default();
    tracing::info!(target: "audit", caller = %caller, old = %old, new = %value, allow_public = args.allow_public, "trusted proxies update");
    Ok(TrustedProxiesReport { value })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ip(s: &str) -> IpAddr {
        s.parse().unwrap()
    }

    fn proxies(v: &str) -> TrustedProxies {
        TrustedProxies::parse(v).unwrap()
    }

    #[test]
    fn entries_are_addresses_or_cidr_ranges_and_one_bad_entry_refuses_all() {
        assert!(TrustedProxies::parse("").unwrap().0.is_empty());
        assert_eq!(proxies("10.0.0.1, 10.0.4.0/24 ,2001:db8::/32").0.len(), 3);
        for bad in [
            "10.0.0.1,nope",
            "10.0.0.0/33",
            "2001:db8::/129",
            "10.0.0.0/x",
            "10.0.0.1:80",
            "0.0.0.0/0",
            "10.0.0.0/7",
            "::/0",
            "2001:db8::/31",
            "::ffff:0:0/96",
            "::ffff:10.0.0.0/100",
            "::ffff:0:0/95",
            "::ffff:0:0/0",
        ] {
            assert!(TrustedProxies::parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_mapped_range_shorter_than_96_names_the_rule() {
        let err = TrustedProxies::parse("::ffff:0:0/80")
            .unwrap_err()
            .to_string();
        assert!(err.contains("shorter than /96"), "{err}");
    }

    #[test]
    fn public_space_is_detected() {
        let rfc1918_192 = std::net::Ipv4Addr::new(192, 168, 1, 0);
        for private in [
            "10.0.0.0/8".to_string(),
            "172.17.0.0/16".to_string(),
            format!("{rfc1918_192}/24"),
            "127.0.0.1".to_string(),
            "100.64.0.0/10".to_string(),
            "fd00:1::/32".to_string(),
            "fe80::/64".to_string(),
            "::1".to_string(),
            format!("::ffff:{rfc1918_192}"),
        ] {
            assert!(!proxies(&private).covers_public_space(), "{private}");
        }
        for public in [
            "8.0.0.0/8",
            "172.0.0.0/8",
            "203.0.113.9",
            "2001:db8::/32",
            "fc00::/6",
        ] {
            assert!(
                TrustedProxies::parse(public)
                    .map(|t| t.covers_public_space())
                    .unwrap_or(true),
                "{public}"
            );
        }
    }

    #[test]
    fn membership_is_compared_in_canonical_form() {
        let t = proxies("10.0.4.0/24,::ffff:192.0.2.1,2001:db8::/32");
        assert!(t.contains(ip("10.0.4.200")));
        assert!(t.contains(ip("::ffff:10.0.4.9")));
        assert!(t.contains(ip("192.0.2.1")));
        assert!(t.contains(ip("2001:db8:ffff::1")));
        assert!(!t.contains(ip("10.0.5.1")));
        assert!(!t.contains(ip("2001:db9::1")));
    }

    #[test]
    fn throttle_keys_fold_ipv6_to_its_64_and_mapped_v4_to_v4() {
        assert_eq!(
            throttle_key(ip("2001:db8:1:2:aaaa::1")),
            throttle_key(ip("2001:db8:1:2:bbbb::9"))
        );
        assert_ne!(
            throttle_key(ip("2001:db8:1:2::1")),
            throttle_key(ip("2001:db8:1:3::1"))
        );
        assert_eq!(throttle_key(ip("::ffff:198.51.100.7")), "198.51.100.7");
    }

    fn key(peer: &str, xff: &str, trusted: &str) -> String {
        client_key(ip(peer), std::iter::once(xff), &proxies(trusted))
    }

    #[test]
    fn forwarded_for_from_an_untrusted_peer_is_ignored() {
        assert_eq!(key("203.0.113.9", "198.51.100.1", ""), "203.0.113.9");
        assert_eq!(
            key("203.0.113.9", "198.51.100.1", "10.0.0.2"),
            "203.0.113.9"
        );
    }

    #[test]
    fn the_rightmost_untrusted_hop_is_the_client() {
        assert_eq!(
            key("10.0.0.2", "1.1.1.1, 198.51.100.7, 10.0.0.3", "10.0.0.0/24"),
            "198.51.100.7"
        );
        assert_eq!(
            key("::ffff:10.0.0.2", "198.51.100.7", "10.0.0.2"),
            "198.51.100.7"
        );
    }

    #[test]
    fn hops_with_ports_and_brackets_parse() {
        assert_eq!(
            key("10.0.0.2", "198.51.100.7:4433", "10.0.0.2"),
            "198.51.100.7"
        );
        assert_eq!(
            key("10.0.0.2", "[2001:db8:1:2::5]:443", "10.0.0.2"),
            "2001:db8:1:2::/64"
        );
        assert_eq!(
            key("10.0.0.2", "[2001:db8:1:2::5]", "10.0.0.2"),
            "2001:db8:1:2::/64"
        );
    }

    #[test]
    fn an_unparseable_rightmost_hop_stops_the_walk_at_the_peer() {
        assert_eq!(
            key("10.0.0.2", "198.51.100.7, unknown", "10.0.0.2"),
            "10.0.0.2"
        );
        assert_eq!(
            key("10.0.0.2", "198.51.100.7, %%garbage", "10.0.0.2"),
            "10.0.0.2"
        );
        assert_eq!(key("10.0.0.2", "", "10.0.0.2"), "10.0.0.2");
    }
}
