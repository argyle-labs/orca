# Sync and reconcile

This page explains how orca turns a merged commit in your config repo into changes on the fleet, and how it keeps the fleet matching the config repo afterwards.

Status: Proposal.

orca reads the repository through the config-source setting ([`../config-repo.md`](../config-repo.md)). That setting covers the URL, branch, signature verification, webhook and poll interval.

## The flow

1. **Change.** Edit a file and open a PR, or make the change in the orca UI, which opens the PR for you. Stage 1 lint runs on the PR.
2. **Merge.** A forge webhook notifies orca right away, and a poll runs as a backup. orca pulls the commit and verifies its SSH signature.
3. **Check.** Stage 2 runs against the live fleet.
4. **Plan.** orca diffs the declared tree against live state and builds one plan, ordered by the tree:
   1. networks
   2. datasets and exports
   3. clusters and nodes
   4. guests
   5. orca and plugins
   6. containers and routes

   Each step names the system that carries it out. The plan lists every secret it will create.
5. **Approve.** The plan waits in orca for approval. Destructive steps always wait. You can mark routine kinds, such as an image bump, to apply on their own.
6. **Apply.** Each step runs through the right plugin on the right system. A step must pass its health check before the next one starts, and a failed step rolls back.
7. **Record.** The plan, its result and its source commit go into orca's history. The topology view shows the new state.
8. **Watch.** An hourly drift check compares the live fleet to the config repo.

## Stage 2

Before planning, orca checks:
- Each system is reachable, and its kind matches what is actually there.
- Each export path exists on the primary and the secondary, and replication can run.
- Each plugin has a release for that platform and version, and a private `repo`'s credential can read its releases.
- Each VLAN exists on the switches and the gateway.
- Each secret ref resolves through its source's plugin.
- Each guest fits: the node has enough CPU, memory and disk.
- Each image can be pulled.
- Each declared address matches the wire.

Anything that cannot be done becomes an **orca finding** on that part of the topology, with a remediation plan. The rest of the commit still plans normally.

## Drift

A difference between live state and the config repo becomes a finding with one of two fixes:
- a reconcile plan that brings the fleet back to the config repo, or
- a PR that brings the config repo up to date, when the live change was made on purpose.

## Adopting a config repo

`orca config export` writes the live fleet into this layout as one PR for review. It pins every current address, so the first sync changes no address.
