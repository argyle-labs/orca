//! The host's default gateways, read from the kernel routing tables. Linux
//! only; elsewhere none are found and callers must decide what that means.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

const ROUTE_V4: &str = "/proc/net/route";
const ROUTE_V6: &str = "/proc/net/ipv6_route";
const RTF_UP: u32 = 0x1;
const RTF_GATEWAY: u32 = 0x2;

/// The gateway of every default route that is up, IPv4 and IPv6.
pub fn default_gateways() -> Vec<IpAddr> {
    let read = |p| std::fs::read_to_string(p).unwrap_or_default();
    let mut out: Vec<IpAddr> = parse_v4(&read(ROUTE_V4))
        .into_iter()
        .map(IpAddr::V4)
        .collect();
    out.extend(parse_v6(&read(ROUTE_V6)).into_iter().map(IpAddr::V6));
    out.dedup();
    out
}

fn up_gateway(flags: &str) -> bool {
    u32::from_str_radix(flags, 16).is_ok_and(|f| f & (RTF_UP | RTF_GATEWAY) == RTF_UP | RTF_GATEWAY)
}

/// `/proc/net/route` rows are `Iface Destination Gateway Flags …`, with
/// addresses as little-endian hex.
fn parse_v4(table: &str) -> Vec<Ipv4Addr> {
    table
        .lines()
        .skip(1)
        .filter_map(|line| {
            let cols: Vec<&str> = line.split_whitespace().collect();
            let (dest, gw, flags) = (cols.get(1)?, cols.get(2)?, cols.get(3)?);
            if *dest != "00000000" || !up_gateway(flags) {
                return None;
            }
            u32::from_str_radix(gw, 16)
                .ok()
                .map(|g| Ipv4Addr::from(g.swap_bytes()))
        })
        .collect()
}

/// `/proc/net/ipv6_route` rows are `dest dest_len src src_len next_hop metric
/// refcnt use flags iface`, with addresses as big-endian hex.
fn parse_v6(table: &str) -> Vec<Ipv6Addr> {
    table
        .lines()
        .filter_map(|line| {
            let cols: Vec<&str> = line.split_whitespace().collect();
            let (dest, len, hop, flags) = (cols.first()?, cols.get(1)?, cols.get(4)?, cols.get(8)?);
            if !dest.trim_start_matches('0').is_empty() || *len != "00" || !up_gateway(flags) {
                return None;
            }
            u128::from_str_radix(hop, 16).ok().map(Ipv6Addr::from)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_every_up_ipv4_default_gateway() {
        let table = "Iface\tDestination\tGateway \tFlags\tRefCnt\tUse\tMetric\tMask\n\
                     eth0\t0000000A\t00000000\t0001\t0\t0\t0\t00FFFFFF\n\
                     eth0\t00000000\t0100000A\t0003\t0\t0\t100\t00000000\n\
                     wg0\t00000000\t0200000A\t0003\t0\t0\t200\t00000000\n\
                     eth1\t00000000\t0300000A\t0002\t0\t0\t300\t00000000\n";
        assert_eq!(
            parse_v4(table),
            vec![Ipv4Addr::new(10, 0, 0, 1), Ipv4Addr::new(10, 0, 0, 2)]
        );
        assert!(parse_v4("Iface\tDestination\tGateway\tFlags\n").is_empty());
    }

    #[test]
    fn finds_up_ipv6_default_gateways() {
        let zero = "00000000000000000000000000000000";
        let hop = "fd000000000000000000000000000001";
        let table = format!(
            "{zero} 00 {zero} 00 {hop} 00000400 00000001 00000000 00000003 eth0\n\
             {zero} 00 {zero} 00 {hop} 00000400 00000001 00000000 00000002 eth1\n\
             fd000000000000000000000000000000 40 {zero} 00 {zero} 00000100 00000001 00000000 00000001 eth0\n"
        );
        assert_eq!(
            parse_v6(&table),
            vec!["fd00::1".parse::<Ipv6Addr>().unwrap()]
        );
    }
}
