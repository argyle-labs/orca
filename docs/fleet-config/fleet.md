# The fleet file

This page explains `fleet.toml`, the file that holds fleet-wide settings: identity, release sources, update channel, entry, the replicated store and rollout.

Status: Proposal.

Example: [`fleet.toml`](https://github.com/argyle-labs/meerkat/blob/main/fleet.toml).

## `[fleet]`

`name` and `domain`. The domain is the suffix for every derived LAN FQDN.

## Secrets sources

`[[secrets.source]]` is described in [secrets.md](secrets.md#sources).

## Release sources

Each `[[source]]` declares:
- `name`
- `kind`: `gitea`, `github`, `gitlab`, `http-index` or `oci`
- `url`, `org`
- `token` ref: omit it for public-only access
- `signing` (for example a minisign key ref)
- `trust` (for example `signed-only`)

`[release]` declares:
- `channel` (`stable` or `beta`): the fleet default, which everything inherits
- `auto_update = { orca, plugins, window }`
- `priority`: sources tried in order. orca moves to the next source on an error or a missing asset.
- `orca = { sources }` and `plugins = { sources }`: per-artifact orders

A single plugin overrides its source with `[plugin] source` or with `repo` ([plugins.md](plugins.md#repo)).

## `[entry]`

`fqdn`, `primary` and `fallback`. Fallback is independent of roles: any orca member listed in `fallback` can serve the entry. The primary carries the `orca-entry` role and usually serves the UI at the entry FQDN.

## `[mesh.store]`

The consistent store ([`../raft-store.md`](../raft-store.md)) is openraft over SQLite. Each domain crate owns its tables and declares their tier. `[mesh.store]` declares:

- `voters`: members that vote in the raft quorum.
- `learners`: members that replicate and serve local reads but never vote. A roster member named nowhere is a learner.
- `excluded`: members that run no raft node; their writes and reads go to a voter over the mesh.
- `reads`: `local` (the default) or `linearizable`. A caller can still ask for a linearizable read on a single call.
- `max_lag`: a follower that has not heard from the leader for this long (`250ms`, `2s`, `1m`, `1h`) first catches up to the leader's read index; if the leader is unreachable it answers locally.

orca applies a change to `voters` after adding every new member as a learner that has caught up. A member joins only when its mesh certificate names the system the roster lists; being in the mTLS roster is the only admission. No `/v1` operation reports the store's leader, term or per-peer lag yet.

## `[rollout]`

`waves` is an ordered list of system groups. orca and plugin updates roll out one wave at a time, starting with the least critical systems.

## Lint rules

- Release sources: each name used in `priority` or in a plugin override is declared. Each source has a token ref or is public.
- The channel exists on every release source a plugin uses.
- Store membership: every member is exactly one of voter, learner or excluded.
- Voters are orca members that never `sleep_when_idle`.
- There are at least 3 voters. An even voter count is a warning, because it adds no fault tolerance.
- Lint reports each physical failure domain (a node plus its guests). It fails if losing any one domain would lose quorum.
