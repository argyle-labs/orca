# Fleet config: configuration as code

This is the operator and contributor reference for your fleet config repo: the git repository that declares a whole fleet as one typed tree. orca lints it, plans changes from it, and reconciles the fleet to it.

Status: Proposal. These pages describe the adopted design. Wherever the design and the tree disagree, the code is the source of truth. The lint, export, anonymize and secret-migration operations have no command yet; see [`../dev/api-cutover-gaps/slices/config.md`](../dev/api-cutover-gaps/slices/config.md).

Concrete files live in the public example repo [meerkat](https://github.com/argyle-labs/meerkat). meerkat is an anonymized example config repo, produced from a working fleet. These pages link to its files and do not inline examples.

## How it works

1. You edit a file and open a PR in your config repo. You can also make the change in the orca UI, which opens the PR for you.
2. The config lint (stage 1) runs in pre-commit and in the config repo's CI. A PR that fails it cannot merge.
3. On merge, orca pulls the commit, verifies its signature, and checks it against the live fleet (stage 2).
4. orca builds one ordered plan, waits for approval where it is needed, and applies it system by system.
5. An hourly drift check compares the live fleet to the config repo.

orca reads the repository through the typed config-source setting described in [`../config-repo.md`](../config-repo.md).

## Pages

- [`overview.md`](overview.md): the model, the repo layout, and how the path defines the parent.
- [`systems-and-workloads.md`](systems-and-workloads.md): systems, workloads as placements, workload `kind`, the plugin settings schema, stacks, roles, resources, interfaces, container networks.
- [`migrations.md`](migrations.md): changing a workload's `kind` or parent, `[workload.migrate]`, the migration plan, runtime seams.
- [`plugins.md`](plugins.md): how plugins are declared and placed, endpoints, generated proxy and DNS entries, source levels, channels, the UI plugin.
- [`routes-and-forwards.md`](routes-and-forwards.md): ordered routes, the lan plus tailnet default, pinned addresses, wan forwards.
- [`networks.md`](networks.md): networks, segmentation zones, policy, the gateway role, tunnels, tailnet.
- [`network-gear.md`](network-gear.md): switches, access points, unmanaged devices, clients.
- [`datasets.md`](datasets.md): datasets, exports, mounts, credentials, replication, cleanup.
- [`backups.md`](backups.md): targets, types, per-workload backups, 3-2-1, restore testing.
- [`power.md`](power.md): UPS units, shutdown waves, startup, the clean-reboot sequence.
- [`secrets.md`](secrets.md): SecretRef, secrets sources, fallback, bootstrap, vault segmentation, migration and rotation.
- [`fleet.md`](fleet.md): `fleet.toml`: release sources, channel, entry, rollout, `[mesh.store]`.
- [`apps.md`](apps.md): apps, environments, deploy targets, environment data.
- [`lint.md`](lint.md): the config lint and every rule, grouped by area.
- [`sync.md`](sync.md): stage 2, plans, apply, drift.
- [`meerkat.md`](meerkat.md): how meerkat is produced from a private config repo by anonymization.

## meerkat files referenced

Every meerkat path these pages link to, relative to `https://github.com/argyle-labs/meerkat/blob/main/`:

- `fleet.toml`
- `networks.toml`
- `backups/targets/local.toml`
- `backups/targets/local-smb.toml`
- `backups/targets/s3.toml`
- `backups/targets/pbs.toml`
- `backups/targets/offsite.toml`
- `backups/policy.toml`
- `backups/types/files.toml`
- `backups/types/postgres.toml`
- `backups/types/guest.toml`
- `backups/types/config.toml`
- `backups/types/plugin.toml`
- `apps/example-app/app.toml`
- `apps/example-app/environments/dev.toml`
- `apps/example-app/environments/uat.toml`
- `apps/example-app/environments/prod.toml`
- `network/switches/core-switch.toml`
- `network/switches/access-switch.toml`
- `network/devices/poe-injector.toml`
- `network/clients/game-console-1.toml`
- `network/clients/media-player-1.toml`
- `network/access-points/ap-1.toml`
- `network/access-points/ap-2.toml`
- `datasets/data.toml`
- `datasets/data/media.toml`
- `datasets/data/media/tv.toml`
- `datasets/data/media/books.toml`
- `datasets/data/photos.toml`
- `datasets/backups.toml`
- `datasets/backups/network.toml`
- `datasets/backups/pbs.toml`
- `datasets/downloads.toml`
- `datasets/isos.toml`
- `datasets/orca.toml`
- `datasets/s3/backups.toml`
- `datasets/s3/cache.toml`
- `datasets/s3/offsite.toml`
- `power/shutdown.toml`
- `power/ups/ups-1.toml`
- `power/ups/ups-2.toml`
- `cluster-1/cluster.toml`
- `cluster-1/plugins/proxmox.toml`
- `cluster-1/node-a/system.toml`
- `cluster-1/node-a/workloads/docker-host-1/system.toml`
- `cluster-1/node-a/workloads/docker-host-1/workloads/plex.toml`
- `cluster-1/node-a/workloads/docker-host-1/workloads/sonarr.toml`
- `cluster-1/node-a/workloads/docker-host-1/workloads/qbittorrent.toml`
- `cluster-1/node-a/workloads/docker-host-1/workloads/ts-ingress.toml`
- `cluster-1/node-b/system.toml`
- `cluster-1/node-b/workloads/opnsense.toml`
- `cluster-1/node-b/workloads/adguard.toml`
- `cluster-1/node-c/system.toml`
- `cluster-1/node-c/workloads/haos.toml`
- `cluster-1/node-c/workloads/nas-vm-1/system.toml`
- `cluster-1/node-c/workloads/nas-vm-1/plugins/nut.toml`
- `cluster-1/node-c/workloads/entry-1/system.toml`
- `cluster-1/node-c/workloads/entry-1/plugins/onepassword.toml`
- `cluster-1/node-c/workloads/entry-1/plugins/mikrotik.toml`
- `cluster-1/node-c/workloads/entry-1/workloads/immich.toml`
- `cluster-1/node-c/workloads/entry-1/workloads/ntfy.toml`
- `nas-1/system.toml`
- `nas-1/plugins/smb.toml`
- `nas-1/workloads/pbs.toml`
- `workstation-1/system.toml`
- `workstation-1/plugins/penguin.toml`
- `workstation-2/system.toml`
- `workstation-3/system.toml`
- `workstation-3/plugins/walrus.toml`
