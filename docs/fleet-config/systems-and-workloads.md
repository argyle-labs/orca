# Systems and workloads

This page covers how the config repo declares machines (systems) and the VMs, LXCs, containers and cloud services that run on them (workloads).

Status: Proposal.

## Systems

A system is a folder that holds a `system.toml`. It has three parts, each in its own file:

- `system.toml`: the machine itself. Kind, roles, `[system.orca]`, routes, interfaces, resources, power, shared container networks.
- `workloads/<name>.toml`: one workload per file.
- `plugins/<name>.toml`: one standalone plugin per file. See [plugins.md](plugins.md).

**Kinds** form a closed set: `proxmox-node`, `lxc`, `vm`, `unraid`, `workstation`.

**Roles** add fields and permissions:

- `docker-host`: provides the `docker` runtime. Brings the docker plugin.
- `podman-host`: provides the `podman` runtime. Brings the podman plugin. One host can hold both `docker-host` and `podman-host`.
- `storage`: lets the system be a dataset's `primary` or `secondary`.
- `orca-entry`: the system serves the fleet's front door ([fleet.md](fleet.md)).
- `gateway`: the system or workload routes the fleet's networks ([networks.md](networks.md)).

A `proxmox-node` provides the `vm` and `lxc` runtimes through the proxmox plugin.

**`[system.orca] installed`** defaults to true for systems and false for workloads. A system marked ● in the tree runs orca. A system marked ○ is managed by its parent's orca.

Examples:
- a Proxmox node: [`cluster-1/node-a/system.toml`](https://github.com/argyle-labs/meerkat/blob/main/cluster-1/node-a/system.toml)
- an LXC container host: [`cluster-1/node-a/workloads/docker-host-1/system.toml`](https://github.com/argyle-labs/meerkat/blob/main/cluster-1/node-a/workloads/docker-host-1/system.toml)
- the fleet entry: [`cluster-1/node-c/workloads/entry-1/system.toml`](https://github.com/argyle-labs/meerkat/blob/main/cluster-1/node-c/workloads/entry-1/system.toml)
- an unraid storage VM: [`cluster-1/node-c/workloads/nas-vm-1/system.toml`](https://github.com/argyle-labs/meerkat/blob/main/cluster-1/node-c/workloads/nas-vm-1/system.toml)
- an unraid storage host: [`nas-1/system.toml`](https://github.com/argyle-labs/meerkat/blob/main/nas-1/system.toml)
- workstations: [`workstation-1/system.toml`](https://github.com/argyle-labs/meerkat/blob/main/workstation-1/system.toml), [`workstation-2/system.toml`](https://github.com/argyle-labs/meerkat/blob/main/workstation-2/system.toml), [`workstation-3/system.toml`](https://github.com/argyle-labs/meerkat/blob/main/workstation-3/system.toml)

### Interfaces

Each `[[interface]]` names the NIC, the fleet network it sits on, and optionally its `mac`, `speed`, `vlan` and `wake` (Wake-on-LAN). Every interface draws its address from its network's pool or has one set by hand. [`cluster-1/node-b/system.toml`](https://github.com/argyle-labs/meerkat/blob/main/cluster-1/node-b/system.toml) shows a node with both a LAN and a WAN interface.

### Resources

`[resources]` sets the cores, memory and CPU weight. A value is either fixed or relative to the host, for example `{ of_host = "all", reserve = 2 }` or `{ of_host = "75%" }`. CPU may be overcommitted. Memory may not. docker-host-1's file shows a relative core allocation with a fixed memory cap.

### Container networks

Container networks have two owners:

- **App-private networks are not declared.** A network used only inside one service's stack (an app and its database and cache) comes from that plugin's manifest. orca creates it with the stack and picks a free subnet.
- **Shared and host networks** are declared on the system as `[[container_network]]`, with a `driver` (`bridge`, `macvlan`, `ipvlan` or `internal`) and its addressing. The same declaration serves both engines.
  - A `macvlan` or `ipvlan` network maps to a fleet network and takes its range from that network's reserved block. This gives containers their own LAN addresses.
  - An `internal` network has no egress, so only its members can talk to each other.
  - An `egress = "<tunnel>"` network sends all of its internet traffic through that tunnel ([networks.md](networks.md#vpn-egress)).

docker-host-1's `system.toml` declares the shared kinds.

## Workloads

A workload is a **placement**, not a recipe. Its file says which plugin runs and, by its path, where. Everything about how the service runs comes from the plugin's manifest for the release on its channel: supported runtimes, image and digest, served ports, appdata layout, internal networks, sidecars, health checks, required capabilities and named mount slots.

A workload is one file under `workloads/`, or a folder with its own `system.toml` when the workload runs things itself. It declares only what is specific to this fleet:

- `plugin`: the orca plugin that manages it. Declaring it here is what installs that plugin on the host ([plugins.md](plugins.md)).
- `name`: defaults to `plugin`. Set it only for a second instance or a rename, for example `plugin = "radarr"`, `name = "radarr-4k"`. The file name equals the resolved name.
- `kind`: required. See [Kind](#kind).
- `routes`, `[[attach]]` (the shared container networks it joins), and `[[forward]]` ([routes-and-forwards.md](routes-and-forwards.md)).
- `[mounts]`: datasets bound to the plugin's mount slots ([datasets.md](datasets.md#mounts)).
- `[secrets]`: bindings for the plugin's secret slots, as SecretRefs ([secrets.md](secrets.md)).
- `[resources]`, `[[backup]]` ([backups.md](backups.md)).
- `[workload.power] ups`. A workload without one inherits its parent's UPS ([power.md](power.md)).
- `[workload.tailscale]`: exit node or subnet router ([networks.md](networks.md#tailnet)).
- `[workload.migrate]` ([migrations.md](migrations.md)).
- `[plugin.config]`: required settings and real overrides for the plugin it brings.
- `[override]`: an explicit override of a manifest fact, such as an image pin, with a `reason`.

With nothing fleet-specific to say, a workload is `[workload]` with `plugin` and `kind`.

**Workloads with no plugin** (a bare container) declare their own `image`, a `serves = [{ port, protocol, name }]` list, and `[[mount]]` entries with an `at` path.

### Kind

`kind` names what a workload runs on. It is one required field with no default. On a system, `kind` is the system's kind from the closed set above. Its values are not a closed list in core. Each runtime plugin registers the runtimes it provides:

| Plugin | Runtimes |
|---|---|
| proxmox | `vm`, `lxc` |
| docker | `docker` |
| podman | `podman` |
| cloudflare | `cloudflare-workers`, `cloudflare-containers` |
| aws | `aws-ecs`, `aws-lambda` |
| digitalocean | `do-app`, `do-droplet` |

The parent must provide the runtime: a `proxmox-node` for `vm` and `lxc`, a `docker-host` for `docker`, a `podman-host` for `podman`, or an environment target for cloud runtimes. The plugin's manifest must support it. Changing `kind` is a migration ([migrations.md](migrations.md)).

`rootless = true` runs a podman container rootless. Under rootless, a published port below 1024 needs a declared exception.

### Plugin settings schema

Each plugin manifest publishes a typed settings schema with three tiers:

- **Defaults**: port, appdata location, mount-slot paths, resources. The config repo never repeats them.
- **Required**: what the fleet must supply, such as a secret slot or the datasets bound to its mount slots.
- **Optional overrides.**

Secrets are named secret slots with `required` and `generate` flags. A generatable slot left unbound is created and synced by orca ([datasets.md](datasets.md#mount-credentials)). A required slot that cannot be generated and is left unbound is a lint error naming the slot.

### One service is one workload

A plugin's manifest defines its whole stack: the app plus its sidecars (databases, caches, workers), with their images, internal network, appdata and start order. The config repo declares one workload for the stack. Its backups cover the whole stack, and the plugin knows how to dump its database consistently. There are no separate files for a service's database, cache or worker.

### App workloads

An app's containers belong to the app, not to a system folder. `apps/<app>/` declares the app and its environments, and the app's plugin imports its stack into the target at deploy time ([apps.md](apps.md)).

Examples:
- a Plex workload with a wan route and forward: [`plex.toml`](https://github.com/argyle-labs/meerkat/blob/main/cluster-1/node-a/workloads/docker-host-1/workloads/plex.toml)
- a workload binding two mount slots: [`sonarr.toml`](https://github.com/argyle-labs/meerkat/blob/main/cluster-1/node-a/workloads/docker-host-1/workloads/sonarr.toml)
- a VPN-only workload: [`qbittorrent.toml`](https://github.com/argyle-labs/meerkat/blob/main/cluster-1/node-a/workloads/docker-host-1/workloads/qbittorrent.toml)
- a minimal workload: [`ntfy.toml`](https://github.com/argyle-labs/meerkat/blob/main/cluster-1/node-c/workloads/entry-1/workloads/ntfy.toml)
- a stack with sidecars as one workload: [`immich.toml`](https://github.com/argyle-labs/meerkat/blob/main/cluster-1/node-c/workloads/entry-1/workloads/immich.toml)
- a gateway VM: [`opnsense.toml`](https://github.com/argyle-labs/meerkat/blob/main/cluster-1/node-b/workloads/opnsense.toml)
- an LXC with full plugin config: [`adguard.toml`](https://github.com/argyle-labs/meerkat/blob/main/cluster-1/node-b/workloads/adguard.toml)
- a VM: [`haos.toml`](https://github.com/argyle-labs/meerkat/blob/main/cluster-1/node-c/workloads/haos.toml)
- a workload on its dataset's primary (`local = true`): [`nas-1/workloads/pbs.toml`](https://github.com/argyle-labs/meerkat/blob/main/nas-1/workloads/pbs.toml)

## How to

- **Add a service:** create `workloads/<name>.toml` under a system that provides the runtime, and set `plugin` and `kind`. Add route pins, attaches, mount-slot bindings and secret bindings only where needed.
- **Move a workload, or change its kind:** `git mv` the file, or edit `kind`. orca plans a migration ([migrations.md](migrations.md)).
- **Add a guest:** add a workload with `kind = "vm"` or `"lxc"` under a `proxmox-node`. The proxmox plugin creates it.

## Lint rules

- The tree is sound: a guest's parent is a `proxmox-node`, and a container's host has the matching `docker-host` or `podman-host` role.
- Every workload declares `kind`. Lint fails when the parent does not provide it, or when the workload's plugin does not support it. Stage 2 fails when that runtime is not actually available there.
- `engine` is not a field.
- A workload with a plugin has no `image`, `port`, `appdata.at` or mount path. An image pin is allowed only in `[override]` with a `reason`.
- Lint fetches the plugin's settings schema for its resolved release. It fails on a missing required setting, on a value that only restates a default, and on a key the schema does not define.
- `name` that only repeats `plugin` fails. Two workloads resolving to the same name fail. The file name equals the resolved name.
- A workload file for a container that belongs to another workload's plugin stack fails.
- A workload file under a system that belongs to a declared app's stack fails.
- A `rootless` container publishes no port below 1024 without a declared exception.
- The sum of fixed allocations on a node fits the node. CPU may be overcommitted. Memory may not.
- A system-level `[[container_network]]` attached by only one workload fails. Container network subnets do not overlap each other or any fleet network. A macvlan or ipvlan network maps to a fleet network, and its range sits in that network's reserved block. An `internal` network has no egress.
- Images on plugin-less workloads, and image overrides, are pinned to a tag or a digest. `latest` fails.
- Every interface, route and attach draws from a declared network pool or has an address set by hand.
