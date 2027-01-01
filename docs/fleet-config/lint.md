# Lint

This page explains the config lint, the stage 1 checker for a fleet config repo, and indexes every rule by area.

Status: Proposal.

## Running it

The lint runs offline against a checkout. No command runs it today; see the [config gaps](../dev/api-cutover-gaps/slices/config.md#configlint). In the design it runs in the config repo's pre-commit hook and CI, and a PR that fails it cannot merge. Every problem is reported at once. Each rule has its own test in orca.

## Rules by area

The full text of each rule is on its topic page.

**Structure** (every file)
- Every file matches its type, enums are closed, and unknown fields are rejected.
- Every reference resolves: systems, networks, datasets, plugins, interfaces.
- The tree is sound: every workload's parent provides its `kind`.

**Systems and workloads:** [systems-and-workloads.md](systems-and-workloads.md#lint-rules). Covers the required workload `kind` provided by the parent and supported by the plugin, workloads as placements (no image, port, appdata or mount path), the plugin settings schema, `name` defaulting to the plugin, one workload per stack, app-owned workloads, rootless low ports, resources that fit the node, shared container networks, pinned images, and every address mapped.

**Migrations:** [migrations.md](migrations.md#checks). Covers the target parent providing the new `kind`, satisfiable mounts, devices and interfaces, a backup before stateful moves, and runtime feature needs.

**Plugins:** [plugins.md](plugins.md#lint-rules). Covers declared-in-both, catalog/kind/role fit, typed `[plugin.config]`, generated proxy and DNS entries, the UI plugin, channels, and `source` or `repo`.

**Routes and forwards:** [routes-and-forwards.md](routes-and-forwards.md#lint-rules). Covers route element shape, the lan plus tailnet default, attachment, no duplicated attach addresses, no `port` keys on plugin workloads, tailnet and wan fulfilment, subnet and uniqueness, forward ports, and address uniqueness.

**Networks:** [networks.md](networks.md#lint-rules). Covers VLAN and subnet uniqueness, server attachment, policies that name things not ports, the vendor-neutral gateway, egress and killswitch, and the tailnet.

**Network gear:** [network-gear.md](network-gear.md#lint-rules). Covers declared ports, `connects`, link agreement, trunk VLANs, single plug-in, management addresses, lockout, `managed_by` workloads, controller SSIDs, typing by folder and kind, and client interfaces.

**Datasets, exports and mounts:** [datasets.md](datasets.md#lint-rules). Covers names and aliases, mount-slot bindings, mount exports, replication, export uniqueness, mount credentials, and cleanup safety.

**Backups:** [backups.md](backups.md#lint-rules). Covers every data workload being backed up, declared types and targets, 3-2-1, and that the method fits the protocol.

**Power:** [power.md](power.md#lint-rules). Covers UPS declarations, the NUT host, wave membership and order, mount ordering, the timeout budget, and the gateway and network wave.

**Secrets:** [secrets.md](secrets.md#lint-rules). Covers SecretRef shape, grants, the default source, fallback and credential cycles, the plain-string scan, inline bootstrap only, workstation and prod grants, writable sources, and required secret slots.

**Fleet:** [fleet.md](fleet.md#lint-rules). Covers release sources, channels, and store membership and quorum.

**Apps:** [apps.md](apps.md#lint-rules). Covers environment data direction, never-on-fleet, `max_workloads`, and app workloads kept out of system folders.

## After lint

Stage 2 runs on sync, against the live fleet ([sync.md](sync.md#stage-2)).
