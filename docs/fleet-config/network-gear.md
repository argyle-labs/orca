# Network gear and clients

This page explains how the config repo declares switches, access points, unmanaged devices and client endpoints under `network/`.

Status: Proposal.

Each thing is one file. Its folder and its `kind` type it, never its name. A client whose name contains a gear word, such as `game-console-1`, is a client, because it lives in `network/clients/`.

| Folder | What | Managed |
|---|---|---|
| `network/switches/` | switches | yes, through `managed_by` |
| `network/access-points/` | access points | yes, through `managed_by` |
| `network/devices/` | unmanaged gear, with closed kinds: `unmanaged-switch`, `poe-injector`, `media-converter`, `modem` | no |
| `network/clients/` | endpoints, with closed kinds, a `model`, and one or more `[[client.interface]]` entries | no |

## Switches

A switch file declares:
- `kind`, `os`, `model`, `role`
- `managed_by = { workload = "<controller>" }`: the workload that runs the managing plugin, never a bare system
- `credential`: usually a `{ read, admin }` pair ([secrets.md](secrets.md#credentials))
- `ups`
- its management `[[switch.route]]`
- `[switch.backup]`: a schedule and a dataset
- `[switch.lockout]`: an armed auto-revert (`revert_after`) and the `keep_mgmt` ports a change may never cut

Every physical port is declared, including unused ones (`state = "unused"`). Each used port has a `mode` (`access` or `trunk`), its VLANs, and `connects`. `connects` points at a system interface, another switch's port, an access point, a device or a client, with an optional `via` for passive gear in between.

Examples: [`core-switch.toml`](https://github.com/argyle-labs/meerkat/blob/main/network/switches/core-switch.toml) (core switch) and [`access-switch.toml`](https://github.com/argyle-labs/meerkat/blob/main/network/switches/access-switch.toml) (access switch).

## Access points

An access point file holds only hardware facts: `name`, `model`, `managed_by = { workload = "<controller>" }`, `uplink = { switch, port }`, `ups`, and per-radio overrides.

**SSIDs belong to the controller, not to an AP.** They are declared once in the controller workload as `[[wifi.ssid]]`, each with `name`, `network`, `security`, a passphrase ref and `broadcast_on` (AP names, or `"all"`). The controller plugin reconciles them onto its APs. Examples: [`ap-1.toml`](https://github.com/argyle-labs/meerkat/blob/main/network/access-points/ap-1.toml) and [`ap-2.toml`](https://github.com/argyle-labs/meerkat/blob/main/network/access-points/ap-2.toml).

## Devices

A device declares its `kind`, its `ups`, and `[[device.port]]` entries with `connects`. Example: [`poe-injector.toml`](https://github.com/argyle-labs/meerkat/blob/main/network/devices/poe-injector.toml).

## Clients

A client declares its `kind` and `model`, and one `[[client.interface]]` per network connection. Each interface has a `mac` and a `network`. The wired interface also carries the `uplink = { switch, port }`, and a wireless interface has none. Each `mac` ties that interface to its DHCP reservation.

Client kinds are a closed set, expanded to cover the endpoint types on the network, such as `game-console`, `media-player`, `phone`, `printer` and `iot`. The full list is defined by the `Client` type in orca core. Examples: [`game-console-1.toml`](https://github.com/argyle-labs/meerkat/blob/main/network/clients/game-console-1.toml) and [`media-player-1.toml`](https://github.com/argyle-labs/meerkat/blob/main/network/clients/media-player-1.toml).

## Lint rules

- Every switch in the fleet is declared, and so is every physical port on its model. Lint knows each model's port list.
- Each `connects` resolves to a declared system interface, switch port, access point or device.
- Both ends of a switch-to-switch link agree.
- A trunk carries every VLAN that the far end's interfaces use.
- A system interface is plugged into exactly one port.
- Each switch's management address is in the address map.
- The lockout guard keeps the management port.
- An access point or managed switch without `managed_by = { workload }` fails.
- Each SSID's network is declared and carried on the uplink port of every AP it broadcasts on. `broadcast_on` names only APs that the controller manages.
- Network things are typed by folder and `kind`, never inferred from a name. Device and client kinds are closed sets.
- Each client interface's `mac` matches its DHCP reservation. Only a wired interface has an `uplink`.
- Every switch, device and access point declares a scalar `ups`: a declared UPS or `"none"`.
