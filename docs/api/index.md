# orca API reference

Generated from `openapi.json` by `orca docs generate`. Do not edit by hand.

## Auth

Send `Authorization: Bearer <token>` with an API token or a client session
token. Browsers use the `orca_session` cookie. See [auth](../auth.md).

## Lists

`GET /v1/<resource>` returns a page.

| Parameter | Meaning |
|---|---|
| `q` | case-insensitive search over the resource's text fields |
| filters | the resource's typed filter fields, listed on its page |
| `sort` | `key` and `dir` (`asc` or `desc`); ties break by id |
| `limit` | rows per page, 1 to 200, default 50 |
| `cursor` | the `nextCursor` of the previous page |

| Page field | Meaning |
|---|---|
| `items` | the rows of this page |
| `nextCursor` | the cursor for the next page; absent on the last page |
| `total` | rows across all pages, when cheap to count |
| `findings` | findings about the whole collection |

The cursor is a keyset cursor: it holds the sort key, the direction and the
last row's sort value and id. The next page starts strictly after that row, so
writes between pages never duplicate or skip rows. Send it with the same
`sort`; anything else fails with `invalid_field` on `cursor`.

## Watch

On a resource that offers it, `GET /v1/<resource>?watch=true` streams `Change`
frames: `cursor`, `op` (`upsert`, `delete`, `leave` or `resync`) and `value`.

## Writes

Every write takes `dryRun=true`, which returns `{"plan": ...}` and changes
nothing. A real write returns `{"value": ...}`.

## Bulk patch

`PATCH /v1/<resource>` runs in two steps:

1. Send a `filter` (or `filter.all=true`) and `changes`. orca returns a plan
   with a `planId` that expires after 10 minutes and only its caller can use.
2. Send `{"planId": ...}` to apply it. Rows are patched in waves of at most 8
   (`maxConcurrent` lowers that); after the first failure the rest are
   `skipped`.

## Versioning

Every path is under `/v1`. Changes within `/v1` are additive. A breaking change
ships as `/v2`.

## Resources

| Resource | Description |
|---|---|
| [`accounts`](accounts.md) | A login on a unit, backed by an orca secret no other account uses. A credential value is never returned. |
| [`activities`](activities.md) | Something waiting on a person: an action a blocked call raised, or a plan a dry run recorded. |
| [`alerts`](alerts.md) | An alert: something orca or an external source raised, until it is dismissed or suppressed. |
| [`approvals`](approvals.md) | A request to run a high-risk action, decided by someone other than its requester. |
| [`areas`](areas.md) | A home, a floor or a room, linked to the area it is in by `parentId`. Writing one applies it through every registered area provider. |
| [`automations`](automations.md) | An automation kept by an automation provider. Writing one applies it through every registered automation provider. |
| [`backups`](backups.md) | A backup job: one instance of one backup kind, the targets it is written to, and its last result. |
| [`certs`](certs.md) | A certificate in this host's PKI directory. Keys are never returned, only their path. |
| [`ci-runners`](ci-runners.md) | An act_runner declared as a rootless Podman workload. Jobs run in a nested rootless Podman inside the container; the host socket is never mounted and the cache lives on one declared path under a budget that the disk guard prunes. |
| [`dev`](dev.md) | The isolated dev overlay on this system: a daemon built from a working checkout on its own home and port, beside the untouched prod daemon. |
| [`devices`](devices.md) | A physical or network device, merged across every provider that reports it by its stable identities. |
| [`disk-guard`](disk-guard.md) | The disk guard settings in effect on this system: free-space thresholds, cleanup, log rotation and the CI cache roots, budget and prune. |
| [`hardening-policies`](hardening-policies.md) | A container hardening policy for the fleet, a class of systems or one member; the narrowest scope wins. |
| [`instances`](instances.md) | One configured instance of a plugin's service: its config, checked against the schema the plugin declares, and its secrets as references. |
| [`meshes`](meshes.md) | This mesh or a mesh linked to it. Each keeps its own CA, roster, raft group and admins; a link only carries scoped, signed grants each way. |
| [`models`](models.md) | A model orca can talk to: where it runs, the provider's model name, and whether it is the default. |
| [`mounts`](mounts.md) | A mount: a share placed at a target path on a system. Desired is what is declared; observed is what the owning system last saw. |
| [`networks`](networks.md) | A network: its VLAN, its subnet and its Wi-Fi. Writing one applies it through every registered network provider, and each provider decides where it lands. |
| [`plugins`](plugins.md) | A plugin: its catalog entry joined with what is installed and loaded on this system. |
| [`profiles`](profiles.md) | A profile you own or were given access to: its name and your access. The active one is set with `PATCH /v1/sessions/current`. |
| [`releases`](releases.md) | One release of a repository on a registered release host. |
| [`routes`](routes.md) | The names a workload is published under and the LAN address they point at. Writing one publishes its DNS records, proxy entries and port forwards through every registered realizer. |
| [`rules`](rules.md) | A firewall or NAT rule between named peers. Core resolves each name to addresses and every registered rule provider applies it where it decides. |
| [`secret-holders`](secret-holders.md) | A system declared to hold one vault's read-only token. Only a system whose hardening audit attests it isolated may hold one; every other system forwards its reads of that vault to a holder. |
| [`secrets`](secrets.md) | A reference to a secret: the source that holds the value and its path there. The value is read only through a reveal. |
| [`sessions`](sessions.md) | The result of a write: the change was applied and here is the new value, or it was a dry run and here is the plan. |
| [`settings`](settings.md) | The global settings of this mesh, one document. A system or workload can override `timezone` or `channel` on its own record. |
| [`shares`](shares.md) | A row tagged with the mesh it lives in. |
| [`signup`](signup.md) | Whether a sign-up is open to this caller, and why. |
| [`storage`](storage.md) | A storage provider: a registered backend, what it can do, and the capacity and usage of its volumes as last observed. |
| [`systems`](systems.md) | A row tagged with the mesh it lives in. |
| [`titles`](titles.md) | A row tagged with the mesh it lives in. |
| [`topology`](topology.md) | One node of the fleet graph: systems, workloads of every kind, routes, networks, devices, shares and service endpoints, joined from the mesh cache with their edges, status and finding counts. |
| [`users`](users.md) | A person who signs in to orca: their role, state, tokens and profiles. An invite is a user in the `invited` state. |
| [`workloads`](workloads.md) | A row tagged with the mesh it lives in. |
