# Overview and layout

This page explains the fleet config repo's type model and folder layout, for anyone reading or writing one.

Status: Proposal.

## The model

Every file in the config repo decodes into a Rust type in orca core. orca generates three things from those same types: the JSON Schema for editors, the `orca config lint` checker, and the sync pipeline. Every reference is a typed ID that must resolve, every enum is closed, and lint rejects unknown fields.

| Type | File | Declares |
|---|---|---|
| `Fleet` | `fleet.toml` | domain, release sources and channel, entry, rollout waves, secrets sources, the replicated store ([fleet.md](fleet.md)) |
| `Network` | `networks.toml` | VLANs, subnets, gateways, DHCP, DNS, policy, tunnels, tailnet ([networks.md](networks.md)) |
| `Switch`, `AccessPoint`, `Device`, `Client` | `network/<folder>/<name>.toml` | network gear and endpoints ([network-gear.md](network-gear.md)) |
| `Ups`, `Shutdown` | `power/ups/<name>.toml`, `power/shutdown.toml` | UPS units, shutdown waves, startup order ([power.md](power.md)) |
| `Dataset` | `datasets/<path>.toml` | providers, exports, replication, cleanup ([datasets.md](datasets.md)) |
| `Cluster` | `<cluster>/cluster.toml` | a Proxmox cluster: endpoint, credential, shared storage |
| `System` | `…/<name>/system.toml` | a machine: kind, roles, orca install, routes, interfaces ([systems-and-workloads.md](systems-and-workloads.md)) |
| `Workload` | `…/workloads/<name>.toml` | a placement: the plugin, its `kind`, and fleet-specific settings ([systems-and-workloads.md](systems-and-workloads.md#workloads)) |
| `Route`, `Forward` | inside systems and workloads | reachability and wan port-forwards ([routes-and-forwards.md](routes-and-forwards.md)) |
| `SecretsSource`, `SecretRef`, `Credential` | `fleet.toml` and any secret field | secret resolution ([secrets.md](secrets.md)) |

## The folder tree is the system tree

Each system is a folder that holds a `system.toml`. A system's VMs, LXCs and containers sit in its `workloads/` folder, one file each. When a workload is itself a system, it becomes a folder with its own `system.toml` and `workloads/`, so the tree nests as deep as the fleet does.

**The path defines the parent.** A workload's parent is the system whose `workloads/` folder holds it. No file names its own parent. Moving a guest to another node, or a container to another docker host, is a `git mv`, and orca plans the migration.

Top-level folders:

- [`fleet.toml`](https://github.com/argyle-labs/meerkat/blob/main/fleet.toml) and [`networks.toml`](https://github.com/argyle-labs/meerkat/blob/main/networks.toml): fleet-wide settings.
- `backups/`: shared backup targets, types and the 3-2-1 policy.
- `apps/<app>/`: apps that ship their own plugin, with their environments. The app's workloads are imported by its plugin and never appear under a system folder.
- `network/`: `switches/`, `access-points/`, `devices/`, `clients/`.
- `datasets/`: one file per dataset. The folders mirror the dataset paths.
- `power/`: `ups/` and `shutdown.toml`.
- `<cluster>/`: a cluster folder (`cluster-1/`) holds `cluster.toml`, cluster-wide `plugins/`, and one folder per node.
- `<system>/`: a standalone machine (`nas-1/`, `workstation-1/`, `workstation-2/`, `workstation-3/`).

The cluster in meerkat is described by [`cluster-1/cluster.toml`](https://github.com/argyle-labs/meerkat/blob/main/cluster-1/cluster.toml) and [`cluster-1/plugins/proxmox.toml`](https://github.com/argyle-labs/meerkat/blob/main/cluster-1/plugins/proxmox.toml). A cluster plugin lists `run_on`, and any healthy member answers.

A nested example is [`cluster-1/node-a/workloads/docker-host-1/system.toml`](https://github.com/argyle-labs/meerkat/blob/main/cluster-1/node-a/workloads/docker-host-1/system.toml): docker-host-1 is an LXC on node-a and a docker host, and its containers sit in `cluster-1/node-a/workloads/docker-host-1/workloads/`.

## References

A reference names a declared thing: a system, network, dataset, plugin or interface. A mount names a dataset, never a machine. Because of this, a dataset can change provider, and a workload can change host, without editing anything that uses it.

## Changing the fleet

Every change is a commit. You can edit a file by hand or make the change in the UI, which opens a PR. See [sync.md](sync.md) for how a merged commit becomes a changed system.
