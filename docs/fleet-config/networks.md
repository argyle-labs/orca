# Networks and segmentation

This page explains how `networks.toml` declares the fleet's networks, trust zones, policy, the gateway, VPN tunnels and the tailnet.

Status: Proposal.

Example: [`networks.toml`](https://github.com/argyle-labs/meerkat/blob/main/networks.toml).

## Networks

Each `[[network]]` declares:
- `name`, `description` and `kind` (`vlan`, `tunnel` or `overlay`)
- `vlan`: an id or `"untagged"`
- `mtu`
- `trust`: `trusted`, `restricted`, `isolated` or `guest`
- `[network.ipv4]`: subnet, gateway, DHCP server, range and lease, and `reserved` blocks that lint assigns and DHCP never hands out
- `[network.ipv6]`: prefix, `mode` (`slaac`, `dhcpv6`, `slaac+dhcpv6` or `static`), RA, ULA
- `[network.dns]`: servers, search, zone, upstream
- `[network.ntp]`
- `[network.wan]`: on networks with an uplink

Gateway, DHCP, DNS and NTP servers are names of declared systems or workloads. orca resolves them to addresses.

Networks are named for what they do (`lan`, `iot`, `mqtt`, `egress-vpn`), never for the apps that use them.

## Segmentation zones

Each trust zone gets its own VLAN. The ids below are a generic example, for example only:

| Zone | VLAN |
|---|---|
| mgmt | 10 |
| iot | 20 |
| guest | 30 |
| servers | 40 |
| storage | 50 |
| trusted | 60 |
| media | 70 |
| dmz | 80 |
| egress-vpn | tunnel egress (no VLAN) |

The move from a flat LAN to these zones runs as a sequence of orca plans. Each step is its own plan with its own rollback, and the switch-lockout fallback stays armed throughout ([network-gear.md](network-gear.md#switches)).

0. Grant the gateway plugin's VLAN read scope, and back up the gateway and switch configs off-device.
1. Create the new zone VLANs empty, tagged on trunks only.
2. Fix untagged IoT legs and duplicate DHCP reservations.
3. Restrict `iot` and `guest` to DNS and NTP on the firewall itself.
4. Move media clients.
5. Move workstations, one at a time.
6. Multi-home storage, re-point mounts, then remove the old leg.
7. Move servers, one store voter at a time, with a quorum check between each.
8. Move ingress to the `dmz`, then the forwards.
9. Run the allow-list policy log-only for 48h, then replace the allow-all LAN rule with it. Keep anti-lockout and console access.

**Multi-homing.** A system or workload joins more than one zone by declaring one `[[interface]]` per network. A container does the same with one `[[attach]]` per shared container network. Each interface on a tagged network carries its `vlan`. An untagged interface on a VLAN-carrying bridge is a segmentation leak, and orca reports it as drift. The `eth1` on `iot` in [`docker-host-1/system.toml`](https://github.com/argyle-labs/meerkat/blob/main/cluster-1/node-a/workloads/docker-host-1/system.toml) is the pattern.

## Policy: default deny

Traffic between networks is denied unless a `[[network.policy]]` allows it. Each policy names a `to` network and an `allow` value: a list of names, `"any"`, or `"none"`.

**Policies name things, not ports.** `allow = ["<workload>", "<system>", "<network>"]` lists workloads, systems or networks. orca opens exactly the ports each one's plugin manifest says it serves, and only on the routes it is attached to. A thing with no plugin declares its served ports once in its own file, as `serves = [{ port, protocol, name }]`. `"<name>:<port>"` is allowed only to narrow to one of the ports that thing serves.

Reply traffic is always allowed. An isolated network such as `iot` allows only the specific services it needs on `lan`, and it is denied its own route to the firewall.

## The gateway role

The gateway is a role, not a product. `networks.toml` is vendor-neutral and never names a gateway product. The gateway workload carries `roles = ["gateway"]` and names its plugin. That plugin is `opnsense` today, and `openwrt` or `unifi` (a UniFi gateway) are alternatives. See [`opnsense.toml`](https://github.com/argyle-labs/meerkat/blob/main/cluster-1/node-b/workloads/opnsense.toml).

A gateway plugin implements core's router seams:
- interfaces and VLANs
- DHCP and reservations
- DNS overrides
- NAT and forwards
- firewall policy
- VPN tunnels: WireGuard and OpenVPN, as client and as server

Plugin-specific names (interface names such as `vtnet0` or `opt4`, DHCP daemon names, privilege names) live only in the gateway workload file and in the plugin's manifest. The manifest also declares the privileges each verb needs. orca's privilege audit names any missing scope in the plugin's own terms.

**Swapping gateways:** change `plugin` and the interface names in the gateway workload. Lint checks that the new plugin implements every seam the networks use.

**Conformance suite.** Every gateway plugin must pass one shared router-seam conformance suite. It is a single set of typed cases covering VLANs, DHCP reservations, DNS overrides, forwards, firewall, WireGuard and OpenVPN. Read cases run against the live gateway, read-only. Write cases run against a disposable instance. This proves opnsense, openwrt and unifi on the same cases before any swap.

## VPN egress

The fleet has one egress mechanism.
1. A tunnel network (`kind = "tunnel"`, with `provider`, `protocol` `wireguard` or `openvpn`, `terminates = "<gateway>"`, `credential`, and an optional `port_forward`) is declared once in `networks.toml`.
2. A container host declares a `[[container_network]]` with `egress = "<tunnel>"`.
3. A workload goes behind the VPN by attaching **only** to that container network. Workloads never set `egress` themselves.

From the attached workloads, orca builds the gateway's tunnel interface, gateway, member alias, policy-routing rules and killswitch. With `killswitch = true`, members lose all egress when the tunnel drops. A workload that must stay internet-reachable, such as Plex, does not attach to the egress network.

## Tailnet

`[tailnet]` declares the name, MagicDNS suffix, auth key ref and ACL tags. Exit nodes and subnet routers are declared on each system or workload in `[system.tailscale]` or `[workload.tailscale]`, with `exit_node`, `advertise_routes` and `tags`. orca approves the routes and exit nodes in the tailnet's admin settings. A workload exits through a tunnel by attaching to its egress network.

## Lint rules

- Every VLAN id is unique, and subnets and prefixes do not overlap.
- The gateway, DHCP, DNS and NTP servers are declared systems or workloads attached to that network. Policy targets are declared networks.
- `networks.toml` names no gateway product. The gateway plugin implements every router seam the networks use.
- Egress: each `egress` names a tunnel network, and the tunnel's `terminates` system is its gateway. A killswitch tunnel's members have no other default route.
- A workload attached to an egress network may not also attach to a network that provides a default route. An ingress such as ts-ingress is not an egress member, so this rule does not apply to it.
- Tailnet: every `advertise_routes` entry is a declared network the system is attached to. An exit node has internet egress or a tunnel `egress`. No two exit nodes claim the same name.
- A policy `allow` with a bare port number, a name that serves nothing, or a port its target does not serve fails.
- Container networks: see [systems-and-workloads.md](systems-and-workloads.md#lint-rules).
