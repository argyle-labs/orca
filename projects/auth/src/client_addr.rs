//! Who a web request came from, for throttling and audit, and the
//! `web.trusted_proxies` setting that decides when `X-Forwarded-For` counts.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};

use anyhow::{Result, bail};
use derive::orca_tool;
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

impl ProxyEntry {
    /// An address or CIDR range. An IPv4-mapped IPv6 range of /96 or longer is
    /// stored as the IPv4 range it covers.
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
                match v6.to_ipv4_mapped() {
                    Some(v4) if prefix >= 96 => Self::v4(v4, prefix - 96, raw),
                    _ if prefix > 128 => bail!("'{raw}' has a bad prefix length"),
                    _ => Ok(ProxyEntry::V6 {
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
        Ok(ProxyEntry::V4 {
            base: u32::from(v4) & v4_mask(prefix),
            prefix,
        })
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

#[derive(clap::Args, Serialize, Deserialize, JsonSchema)]
pub struct TrustedProxiesUpdateArgs {
    /// Comma-separated proxy addresses or CIDR ranges whose
    /// `X-Forwarded-For` is believed. Empty trusts no proxy.
    #[arg(long)]
    pub value: String,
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

/// Proxies whose `X-Forwarded-For` the web sign-in routes believe.
#[orca_tool(domain = "auth.trusted_proxies", verb = "detail", role = "admin")]
async fn auth_trusted_proxies_detail(
    _args: TrustedProxiesDetailArgs,
    _ctx: &contract::ToolCtx,
) -> anyhow::Result<TrustedProxiesReport> {
    let conn = db::open_default()?;
    Ok(TrustedProxiesReport {
        value: db::settings::get(&conn, TRUSTED_PROXIES_SETTING)?.unwrap_or_default(),
    })
}

/// [MUTATES STATE] Replace the proxies whose `X-Forwarded-For` the web
/// sign-in routes believe. Every entry must be an IP address or CIDR range,
/// or nothing is changed.
#[orca_tool(
    domain = "auth.trusted_proxies",
    verb = "update",
    role = "admin",
    execute_gated = true,
    data_mutation = false
)]
async fn auth_trusted_proxies_update(
    args: TrustedProxiesUpdateArgs,
    ctx: &contract::ToolCtx,
) -> anyhow::Result<TrustedProxiesReport> {
    TrustedProxies::parse(&args.value)?;
    let value = normalized(&args.value);
    let conn = db::open_default()?;
    let old = db::settings::get(&conn, TRUSTED_PROXIES_SETTING)?.unwrap_or_default();
    db::settings::set(&conn, TRUSTED_PROXIES_SETTING, &value)?;
    let caller = ctx.relay_caller().map(|c| c.username).unwrap_or_default();
    tracing::info!(target: "audit", caller = %caller, old = %old, new = %value, "trusted proxies update");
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
        assert_eq!(proxies("10.0.0.1, 10.1.0.0/16 ,2001:db8::/32").0.len(), 3);
        for bad in [
            "10.0.0.1,nope",
            "10.0.0.0/33",
            "2001:db8::/129",
            "10.0.0.0/x",
            "10.0.0.1:80",
        ] {
            assert!(TrustedProxies::parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn membership_is_compared_in_canonical_form() {
        let t = proxies("10.1.0.0/16,::ffff:192.0.2.1,2001:db8::/32");
        assert!(t.contains(ip("10.1.200.3")));
        assert!(t.contains(ip("::ffff:10.1.0.9")));
        assert!(t.contains(ip("192.0.2.1")));
        assert!(t.contains(ip("2001:db8:ffff::1")));
        assert!(!t.contains(ip("10.2.0.1")));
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
