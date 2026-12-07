//! The host's default IPv4 gateway, read from the kernel routing table. Linux
//! only; elsewhere the gateway is unknown and callers must decide what that means.

use std::net::Ipv4Addr;

const ROUTE_TABLE: &str = "/proc/net/route";
const RTF_UP: u32 = 0x1;
const RTF_GATEWAY: u32 = 0x2;

pub fn default_gateway_v4() -> Option<Ipv4Addr> {
    parse(&std::fs::read_to_string(ROUTE_TABLE).ok()?)
}

/// `/proc/net/route` rows are `Iface Destination Gateway Flags …`, with
/// addresses as little-endian hex.
fn parse(table: &str) -> Option<Ipv4Addr> {
    table.lines().skip(1).find_map(|line| {
        let cols: Vec<&str> = line.split_whitespace().collect();
        let (dest, gw, flags) = (cols.get(1)?, cols.get(2)?, cols.get(3)?);
        let flags = u32::from_str_radix(flags, 16).ok()?;
        let default = *dest == "00000000" && flags & (RTF_UP | RTF_GATEWAY) == RTF_UP | RTF_GATEWAY;
        default.then(|| {
            u32::from_str_radix(gw, 16)
                .ok()
                .map(|g| Ipv4Addr::from(g.swap_bytes()))
        })?
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_up_default_route_gateway() {
        let table = "Iface\tDestination\tGateway \tFlags\tRefCnt\tUse\tMetric\tMask\n\
                     eth0\t0000000A\t00000000\t0001\t0\t0\t0\t00FFFFFF\n\
                     eth0\t00000000\t0100000A\t0003\t0\t0\t100\t00000000\n";
        assert_eq!(parse(table), Some(Ipv4Addr::new(10, 0, 0, 1)));
    }

    #[test]
    fn a_down_or_missing_default_route_is_unknown() {
        let down = "Iface\tDestination\tGateway\tFlags\neth0\t00000000\t0100000A\t0002\n";
        assert_eq!(parse(down), None);
        assert_eq!(parse("Iface\tDestination\tGateway\tFlags\n"), None);
    }
}
