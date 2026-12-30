# Migrations: changing what a workload runs on

This page explains how a config repo edit moves a workload to another runtime or another host, and what orca checks and does to carry it over.

Status: Proposal.

## Triggering a migration

The edit itself is the intent. orca plans a migration, not a delete-and-create, so data, addresses and routes carry over. Two edits trigger one:

- **Changing `kind`:** for example `lxc` to `vm`, `vm` to `docker`, `docker` to `podman`, or `docker` to a cloud runtime.
- **Changing the parent:** moving the file under another parent's `workloads/` with `git mv`. The path defines the parent ([overview.md](overview.md#the-folder-tree-is-the-system-tree)).

## `[workload.migrate]`

This optional table in the workload file tunes how the migration happens:

| Field | Meaning |
|---|---|
| `strategy` | `cold`: stop, copy, start. `warm`: pre-copy while running, then a short final sync and cutover. |
| `window` | A cron window that the cutover must start in. |
| `keep_source` | How long the old instance is kept, stopped, before orca removes it. Default 7 days. |
| `verify` | Health checks that must pass on the new instance before the cutover completes. |

Workload file shapes are in [systems-and-workloads.md](systems-and-workloads.md#workloads).

## The plan

orca builds one plan for review:

1. **Provision** the target runtime on the new parent, from the plugin's manifest and the workload's declared resources, interfaces and mount-slot bindings.
2. **Move state.** Appdata and declared datasets go through the workload's own `[[backup]]` and are restored into the target. This is the same restore seam that restore tests use ([backups.md](backups.md#restore-testing)). Only declared state moves. OS-level state is not copied between runtimes.
3. **Carry identity.** Pinned route addresses and MACs move to the new instance, DNS and reverse-proxy routes are re-pointed, and secret grants follow the workload.
4. **Verify, then stop the old instance.** orca runs the `verify` checks on the new instance, then stops the old one and keeps it for `keep_source`. Until the old instance is removed, rollback to it is one step.

## Checks

These run in lint and in stage 2:

- The target parent provides the new `kind`: a `docker-host` for `docker`, a `podman-host` for `podman`, a `proxmox-node` for `vm` and `lxc`, or an environment target for a cloud runtime. The workload's plugin supports that runtime. Stage 2 confirms the runtime is available there.
- On a move to rootless podman, no published port is below 1024 without a declared exception.
- The workload's mounts, devices (USB, GPU passthrough) and interfaces can be satisfied on the target.
- A workload with state declares a `[[backup]]` before it can migrate.
- A container that needs a kernel feature or device that only an LXC or a VM provides is flagged.

## Runtime seams

Each runtime plugin implements four seams:

| Seam | Role |
|---|---|
| `provision` | Create the instance on its parent. |
| `export` | Produce the workload's declared state. |
| `import` | Load that state into the new instance. |
| `cutover` | Switch identity and traffic to the new instance. |

proxmox, docker, podman, cloud runtimes and future runtimes all migrate through the same planner because they implement the same seams.
