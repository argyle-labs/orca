# Routes and forwards

This page explains how the config repo declares how a thing is reached (routes) and how public ports reach it (forwards).

Status: Proposal.

## Routes

`routes` is an ordered array of the networks a system or workload is reachable on. The order is the fallback order. Each element is either:

- a bare network name, such as `"lan"`, where every field derives, or
- a pinned inline table, `{ network, ipv4, ipv6 }`, where any field you leave out stays derived.

Each element decodes as an untagged enum (string or table). This requires a TOML 1.0 parser. A system has one route per network.

**Default: lan plus tailnet.** A system or workload with no `routes` gets `["lan", "tailnet"]`. Declaring `routes` replaces only the lan part of the default. `tailnet` is always added unless the file says `tailnet = false`, so you never write `"tailnet"` yourself. Write `routes` only to pin an address, add `wan`, or opt out of lan:

- `routes = [{ network = "lan", ipv4 = "<ip>" }]`: pinned lan, plus the implied tailnet.
- `routes = ["tailnet"]`: an egress member that opts out of lan.
- `wan` is never implied. It needs an explicit route plus a `[[forward]]`.

A route's pinned address is the attachment's address. Do not repeat it in `[[attach]]`; keep `[[attach]]` only for the network membership.

orca derives these defaults for each route:

| Field | Default |
|---|---|
| IPv4 and IPv6 | The pinned value. Otherwise orca allocates from the network's pool (containers use the host's macvlan range) and opens a PR that pins it. |
| FQDN | `<name>.<fleet domain>` on the LAN, `<name>.<tailnet>.ts.net` on the tailnet. Pin `fqdn` on a route when it differs from the name. |
| Port | From the plugin's manifest. A workload with no plugin declares `serves = [{ port, protocol, name }]`. There is no `port` key. |
| TLS | LAN: the fleet proxy with ACME. Tailnet: the tailscale certificate. |
| Health check | From the plugin's manifest |

You can set any field by hand to override its default.

**Addresses live on the thing that uses them.** The config repo has no lock file.
- `orca config export` writes every current IPv4, IPv6 and tailscale address into its route, turning bare names into pinned tables. Adopting a config repo therefore changes no address.
- A new route without an address gets one from its network's pool when it is first created, and orca opens a PR that pins it.
- On every sync, orca compares the declared addresses against the networks and against the wire (DHCP leases, ARP and IPv6 neighbor discovery, switch MAC tables). A duplicate, an address outside its subnet or inside the DHCP range, or a declared address seen on another device becomes a finding with a fix.

**Network-specific fulfilment:**
- On a lan-like network, the thing must attach to that network (`[[attach]]` for containers, `[[interface]]` for systems).
- `tailnet` is fulfilled by the system's tailnet ingress (caddy). A container behind a VPN-only network uses a tailscale sidecar with `serves = { workload, network }`, as in [`ts-ingress.toml`](https://github.com/argyle-labs/meerkat/blob/main/cluster-1/node-a/workloads/docker-host-1/workloads/ts-ingress.toml) for [`qbittorrent.toml`](https://github.com/argyle-labs/meerkat/blob/main/cluster-1/node-a/workloads/docker-host-1/workloads/qbittorrent.toml).
- `wan` is fulfilled by a `[[forward]]`.

The proxy routes and DNS records for every route are generated ([plugins.md](plugins.md#generated-proxy-routes-and-dns-records)).

Examples: [`sonarr.toml`](https://github.com/argyle-labs/meerkat/blob/main/cluster-1/node-a/workloads/docker-host-1/workloads/sonarr.toml) pins its lan address, and [`ntfy.toml`](https://github.com/argyle-labs/meerkat/blob/main/cluster-1/node-c/workloads/entry-1/workloads/ntfy.toml) takes the default.

## Forwards

A `[[forward]]` in a workload file publishes the workload on wan. It has these fields:
- `network`: `wan`
- `port`: the **outside** port on wan
- `protocol`
- `to = { workload, port }`: `to.port` is the **inside** port, and defaults to the service's port.

The outside port is never the service's well-known port. Forward from `<outside-port>` (e.g. 40000) to the service port. The gateway plugin builds the NAT rule. See [`plex.toml`](https://github.com/argyle-labs/meerkat/blob/main/cluster-1/node-a/workloads/docker-host-1/workloads/plex.toml).

To pin the public address, add a route `{ network = "wan", ipv4 = "<ip>" }`.

## Lint rules

- Each element of `routes` is a bare network name or `{ network, ipv4, ipv6 }`.
- Each element's `network` is declared.
- On lan-like networks the thing is attached to that network. `tailnet` is fulfilled by the system's tailnet ingress and `wan` by `[[forward]]`.
- A pinned address falls inside its network's subnet and is unique.
- No two routes are on the same network.
- Every system and workload is reachable on lan and tailnet unless it opts out. Each `tailnet = false` is an explicit opt-out.
- The same address pinned in both a route and an `[[attach]]` fails.
- A `port` key on a workload whose plugin declares its ports fails.
- A container's `tailnet` route is fulfilled by the system's tailnet ingress (caddy), not by a container network. qbittorrent's is fulfilled by ts-ingress.
- A wan `[[forward]]`'s outside `port` does not equal the service's well-known port.
- Each IPv4 address sits inside its network's subnet and outside the DHCP range. Each IPv6 address sits inside the prefix. No IP, MAC, hostname or FQDN is used twice.
