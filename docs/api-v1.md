# API v1 resources

The v1 API is a small set of typed resources. Each resource is one Rust type
declared with `#[orca::object(resource = ...)]`; that one declaration gives it a
REST route, an MCP tool and a CLI command with the same arguments and output.
Installing a plugin never adds an operation: plugins implement the seams below
and their data appears in these resources.

The plan for the resource model is in [the resource model](dev/resource-model.md).

## Surfaces

For a resource named `<r>` and a verb `<v>`:

| Surface | Form |
|---|---|
| REST | `/v1/<r>` (list, create, bulk patch) and `/v1/<r>/{id}` (get, patch, delete); a singleton is `/v1/<r>` only |
| MCP | `<r>_<v>`, e.g. `networks_list`, `secrets_reveals_create` |
| CLI | `orca <r> <v>`, e.g. `orca networks list`, `orca rules patch --id iot-out` |

HTTP methods: list and get are `GET`, create is `POST`, patch and bulk patch
are `PATCH`, delete is `DELETE`. The spec is served at `/v1/openapi.json`.

Every write takes `dryRun` (`?dryRun=true` on REST). A dry run returns
`{"plan": ExecutionPlan}` and changes nothing; a real write returns
`{"value": <item>}`.

### Lists

A list takes `cursor`, `limit` (1 to 200, default 50), `q` (case-insensitive
search over the resource's text fields), the resource's typed filter fields and
`sort` (`key` plus `dir` `asc`/`desc`). Without `sort` a list uses the
resource's default order, which is by id unless the resource declares a default
key, and ties under any key break by id. Ids are UUIDv7, so id order is creation
order. It returns a `Page`:

| Field | Meaning |
|---|---|
| `items` | the rows of this page |
| `nextCursor` | pass back for the next page; absent on the last page |
| `total` | rows across all pages, when cheap to count |
| `findings` | findings about the collection as a whole; absent when empty |

The cursor is opaque. It holds the sort key, the direction and the last row's
sort value and id, and the next page starts strictly after that row, so rows
inserted or deleted between pages never cause duplicates or skips. Send it with
the same `sort` it came from; a cursor from another key or direction, or one
that does not parse, fails with `invalid_field` on `cursor`.

### Bulk PATCH

`PATCH /v1/<r>` (`<r>_bulk_patch`, `orca <r> bulk-patch`) runs in two steps:

1. Send a `filter` (or `filter.all=true`) and `changes`. orca selects the
   matching ids, freezes them with the changes and returns a plan with a
   `planId` that expires after 10 minutes. Only the caller who made the plan
   can use it.
2. Send `{"planId": ...}` to apply it. With `dryRun` the plan is shown again
   and kept. Rows are patched in waves of at most 8 (`maxConcurrent` lowers
   that); after the first failure the remaining rows are reported `skipped`
   with the id that caused it.

Changes marked secret, such as a secret's `value`, are never stored in a plan.

### Health and findings

Every item carries `health`: a `state` (`ok`, `degraded`, `down`, `unknown`)
and `findings`. A finding has an `id`, a `cause` and `remediation` (the steps
or actions that resolve it). A finding about one item sits on that item; a
finding about the whole collection sits on the page's `findings`.

An item's health also carries every open alert an [audit](#audits) raised about
it, read from the local alert table: shares from `storage-replication` (by the
share's `replication`), titles from `media-series` (by series name) and
`media-parity` (by external id), and workloads from `container-publish` and
`backup-safety` (by workload name) and `disk-logs` (by member name). An open
alert turns an `ok` item `degraded`; the alert clears on the audit pass after
its cause is fixed.

### Watch

`Change<T>` (`cursor`, `op`: `upsert`/`delete`/`leave`/`resync`, `value`) is the
message type of a `watch=true` stream. No v1 resource serves a watch stream
yet; clients re-read the list.

### Roles

A resource's reads need `any` and its writes need `admin` unless the resource
says otherwise below.

## Settings

Singleton `settings`: `GET`/`PATCH /v1/settings`, `settings_get` /
`settings_patch`, `orca settings get|patch`.

| Field | Meaning |
|---|---|
| `timezone` | IANA timezone; `null` is each system's local time |
| `channel` | the release channel |
| `releaseSources` | where releases come from, in the order tried; a patch replaces the list |
| `autoUpdate` | apply updates in each system's maintenance window |
| `configRepo` | the config repo orca reconciles to; see [`config-repo.md`](config-repo.md) |
| `secretSources` | the secrets sources on this system; omitted below `admin` |
| `allowedRefs` | per secrets source, the ref prefixes it may read; omitted below `admin` |

Setting `configRepo` or `allowedRefs` needs `super-admin` and a caller on the
system itself. A workload can override `timezone`, `channel` and `autoUpdate`.

## Workload

Collection `workloads`, read-only: `GET /v1/workloads`, `GET
/v1/workloads/{id}`, `workloads_list` / `workloads_get`, `orca workloads
list|get`.

Everything orca runs or uses is a workload in one tree linked by `parent`:
machines, guests, containers, cloud and external services. Fields: `id`,
`name`, `parent`, `kind`, `member` (it is an orca system), `plugin`, `state`,
`versioned`, `health`, the overrides `channel`/`timezone`/`autoUpdate` with
their resolved `effective*` values, `areaId`, `routes`, `mounts`, `disks`,
`hardware`, `passthrough` and `updatedAt`. Filters: `parent`, `kind`,
`member`, `plugin`, `state`, `health`, `areaId`.

`GET /v1/workloads/{id}/logs` (`workloads_logs_list`, `orca workloads logs
list --id <id>`) pages a member's logs newest first: the orca daemon log, then
the system journal, each line with its `source`, `level`, `unit` and `at`.
Another member's logs are read on that member. Reading logs needs `admin`.

### Sub-resource lists

`tool_registry::orca_sublist!(T = "<r>" / "<sub>")` with a
`contract::resource::SubList` impl gives `GET /v1/<r>/{id}/<sub>`, the MCP tool
`<r>_<sub>_list` and `orca <r> <sub> list --id <id>`, taking `cursor` and
`limit` and returning a `Page`.

## Route

Collection `routes`, keyed by the workload id: `/v1/routes`, `routes_<verb>`,
`orca routes <verb>`; list, get, create, patch, bulk patch, delete.

| Field | Meaning |
|---|---|
| `id`, `target` | the UUID of the workload this route publishes |
| `fqdn` | the internal DNS name |
| `lan` | the LAN host or IP the names resolve to and the proxy forwards to |
| `tailnet` | the name on the tailnet |
| `public` | the public DNS name; set means it is reachable from the internet |
| `proxy` | `scheme` and `port` of the LAN upstream |

A route's id is its workload's id, so id order is the order the workloads were
created, not the order the routes were.

A write stores the names on the workload, then withdraws the names that went
away and registers the new ones through every route realizer that handles that
kind. Moving `lan` re-registers every name and re-resolves every rule that
names the workload. A realizer that fails leaves a finding on the returned
route. Filters: `target`, `fqdn` (suffix match), `public`, `health`.

## Network

Collection `networks`: `/v1/networks`, `networks_<verb>`, `orca networks <verb>`;
list, get, create, patch, bulk patch, delete.

| Field | Meaning |
|---|---|
| `id` | the network's UUID, assigned on create or when orca first sees a provider's network |
| `name` | the network's unique name; providers hold it by this name, and patching it renames the network |
| `vlan` | 802.1Q tag 1 to 4094; patching `0` removes it |
| `subnet` | CIDR; an empty value removes it |
| `wifi.ssid` | the SSID, trimmed, 1 to 32 bytes; an empty SSID removes the Wi-Fi |

Filters: `name`, `vlan`, `ssid`, `health`. Changing a network's `subnet` or
`name` re-resolves and re-pushes every rule that uses it. Deleting a network
that a rule still uses is refused with a field error on `id` that names those
rules.

## Rule

Collection `rules`: `/v1/rules`, `rules_<verb>`, `orca rules <verb>`; list, get,
create, patch, bulk patch, delete.

| Field | Meaning |
|---|---|
| `id` | the rule's UUID |
| `name` | the rule's unique name |
| `kind` | `allow`, `deny`, `nat-in` or `nat-out` |
| `from`, `to` | a peer: `{"kind":"workload"|"network","name":...}` or `{"kind":"internet"}`; core records the target's `id` |
| `ports` | destination ports; empty means every port |

Rules name their peers by name or `id`; on write core records the target's
`id`, so a peer follows its network or workload across renames. Core resolves
each peer to addresses on every write: a workload to its LAN address, a
network to its subnet, the internet to any address. A peer that does not
resolve is refused with a field error on `from` or `to`. Filters: `name`,
`kind`, `peer` (either side), `health`.

### How networks and rules are served

Network and rule items are served from a cache of what the providers list,
merged with the desired state orca has recorded. Providers hold items by name;
orca keeps each item's `id`, giving one to a provider-listed item the first
time it is seen and keeping it across reads. Reads never wait on a
provider; the cache refreshes in the background every 60 seconds and whenever a
provider registers or goes away. Writes to one kind run one at a time.

A write goes to every provider that lists the item; an item no provider lists,
and every create, goes to every provider. A write every provider refused is
not recorded. Findings:

| Finding | Where | Meaning |
|---|---|---|
| `<kind>.unrealized` | item | desired but no provider holds it; patch or retry, or install a provider |
| `<kind>.drift` | item | providers disagree, or hold a version other than the desired one |
| `<kind>.refused` | item returned by a write | some providers refused the write; retry it |
| `<kind>.refreshing` | page | the providers have not been read yet; the page shows desired state |
| `<kind>.unlisted` | page | some providers could not be listed |
| `<kind>.invalid` | page | some provider items failed validation and are not served |

Findings never name a provider.

## Secret

Collection `secrets`: `/v1/secrets`, `secrets_<verb>`, `orca secrets <verb>`;
list, get, create, patch, bulk patch, delete. Reads need `admin`, writes need
`super-admin`.

| Field | Meaning |
|---|---|
| `id` | the secret's UUID |
| `name` | the secret's unique name; plugins and `orca secrets run` resolve it by this name |
| `source` | `inline` (orca's encrypted store) or a registered secrets backend |
| `path` | the value's path in its source; empty for `inline` |
| `description` | free text |
| `updatedAt` | when it last changed |
| `grants` | who may read the value besides the plugin whose namespace holds it: a `workload` by name or a `user` by id |

`value` is write-only: it is accepted by create and by a patch of one secret
and never returned. Filters: `name`, `source`. Find a secret's `id` by name with
`orca secrets list --name <name>`.

### Reveals

`POST /v1/secrets/{id}/reveals` (`secrets_reveals_create`, `orca secrets
reveals create --id <id> --reason <why>`) returns the value. It needs
`super-admin`, a role that may reveal, and a non-empty `reason`. Every real
reveal, allowed or refused, is audited with the actor, the reason and the
outcome. A dry run returns a plan that carries no inputs.

## Model

Collection `models`: `/v1/models`, `models_<verb>`, `orca models <verb>`;
list, get, create, patch, bulk patch, delete.

| Field | Meaning |
|---|---|
| `id` | the model's UUID |
| `name` | the model's unique name; agents are pinned to it by this name, so it never changes |
| `provider` | `anthropic`, `lmstudio`, `ollama` or `claude-code` |
| `endpoint` | the server of a `lmstudio` or `ollama` model: a URL, or `member://<system-id>:<port>[/<path>]` |
| `modelName` | the provider's name for the model |
| `isDefault` | the model agents use unless pinned; setting it clears the previous default |
| `enabled` | a disabled model is never used |
| `apiKeyMasked` | the stored API key, masked |
| `createdAt` | when it was created |

`apiKey` is write-only: create and a patch of one model accept it, and a patch
with an empty `apiKey` removes the stored key. An `anthropic` model without a
key carries the finding `models.no_api_key`. Every minute the daemon probes
each `lmstudio` and `ollama` server into a cache that `health` reads: a model
whose server did not answer carries `models.backend_unreachable`, and one its
server does not serve carries `models.not_served`. Filters: `name`, `provider`,
`isDefault`, `enabled`, `health`.

## Share

Collection `shares`: `/v1/shares`, `shares_<verb>`, `orca shares <verb>`;
list, get, create, patch, bulk patch, delete.

| Field | Meaning |
|---|---|
| `id` | the share's UUID; a mount references it |
| `name` | the share's unique name |
| `backend`, `fstype`, `options` | the storage backend and how a mount mounts it |
| `credentialMasked` | the stored credential, masked |
| `replication` | the replication whose observed health gates failover |
| `syncTargets` | where the share is synced to |
| `exported` | the share is exported to every system of the fleet |
| `routes` | the routes a mount fails over between, in order |
| `mounts` | every placement of the share: `id`, `host`, `target`, `enabled` |
| `enabled` | a disabled share is not mounted |
| `repaired` | the token of the last permission repair |

`credential` is write-only; a patch with an empty one removes it. A patch that
turns a route off drains it: convergence fails clients off it and, when the
placement's remount policy drains, this system's placements are released.

`PATCH {"repair": <uuid>}` repairs permission drift on every route path served
by the system that receives it, applying the mode and owner sibling shares
carry. Sending a token that already ran changes nothing. A placement on this
system whose writes are denied leaves the finding `shares.write_denied:<target>`
on the share. A share with placements cannot be deleted. Filters: `name`,
`backend`, `fstype`, `replication`, `exported`, `enabled`, `health`.

## Title

Collection `titles`: `/v1/titles`, `titles_<verb>`, `orca titles <verb>`;
list, get, create, patch, bulk patch, delete.

A title is one work merged across every media backend that contributes units,
wanted lists or collections. Its id is stable: it is kept per media type and
canonical external id (or title and year when it has none).

| Field | Meaning |
|---|---|
| `id` | the title's UUID |
| `mediaType` | `movies`, `tv`, `music`, `podcasts`, `audiobooks`, `ebooks` or `comics` |
| `title`, `year`, `series` | what the title is |
| `externalIds` | the canonical external ids it merges on |
| `variants`, `sources` | the copies held and how each is served |
| `downloadedBy`, `servedBy` | the acquirers that got it and the servers that hold it |
| `wanted` | where the request stands across acquirers; absent when nothing wants it |
| `collections` | the collections, series and reading lists that hold it |

The list is served from a cache refreshed every 5 minutes; a write refreshes
it. A backend that does not answer leaves `titles.backend_failed:<backend>` on
every title.

Creating a title requests it: every acquirer of its media type is asked to
want it (`externalIds` or `title`, `prefer`, `reject`, `searchNow`). Deleting a
title stops every acquirer wanting it; held copies are kept.

A patch takes:

| Change | Effect |
|---|---|
| `wanted` | `true` wants the title under `prefer`/`reject`, `false` stops wanting it |
| `rescan`, `search`, `import` | a UUID token: re-read the title on every server, search every acquirer, import completed downloads. A token already run changes nothing |
| `blocklist` | an acquirer-local release id never to grab again |
| `metadata` | `key`/`value` fields each server maps onto its own |
| `collections` | the names of the collections that hold the title; it joins the end of each new one, and a name no server holds is created |

A failed request carries `titles.request_failed`. Filters: `mediaType`,
`wanted`, `health`.

## Activity

Collection `activities`: `/v1/activities`, `activities_<verb>`, `orca
activities <verb>`; list, get, patch, bulk patch. Reads and writes need `any`;
`action` activities are listed and patched only by admins.

An activity is something waiting on a person:

- `action`: steps orca needs carried out before it retries a blocked call
  (`steps`, `code`, `principal`, `outcome`). A pending one carries the finding
  `activities.waiting`.
- `plan`: a plan a dry run recorded for the caller (`changes`, `refusals`,
  `confirmation`, `expiresAt`). Plans belong to the user who made them, expire
  after 10 minutes and are not kept across restarts.

Fields common to both: `id` (an action's id, or a plan's `planId`), `kind`,
`state` (`pending`, `running`, `completed`, `dismissed`), `tool`, `detail`,
`createdAt`, `updatedAt`.

`PATCH {"state": "completed"}` completes an action, with `values` and
`secretValues` as `name=value`, or applies a plan, with `confirmation` when it
is `typed`; the reply's `result` is the output of the call that ran. A plan is
planned again first and refused as `plan_stale` when it would now do something
else, `plan_expired` when unknown, expired or applied, `plan_refused` with
refusals, and `confirmation_mismatch` on a wrong phrase. `PATCH {"state":
"dismissed"}` drops either without running anything. Filters: `kind`, `state`,
`tool`, `health`.

## Alert

Collection `alerts`: `/v1/alerts`, `alerts_<verb>`, `orca alerts <verb>`;
list, get, create, patch, bulk patch.

| Field | Meaning |
|---|---|
| `id` | the alert's UUID |
| `key` | a stable dedup id, e.g. `unraid:<host>:<src_id>`, `diag:<provider>:<id>`, `security:<unit>:<scanner>:<id>:<package>` |
| `source`, `sourceRef` | where it came from, and the source's own id for dismissing it there |
| `severity` | `info`, `warn`, `error` or `critical` |
| `actionable`, `fix` | the user can act on it; `fix` is a `url`, a diagnostics `provider`/`repairId`, or an `action` on a `unit` |
| `title`, `body` | what happened |
| `audience` | `user` when it is actionable or at least `error`, else `system` |
| `state` | `active`, `dismissed` or `suppressed` |
| `userId` | the user it is aimed at |
| `createdAt`, `updatedAt` | RFC 3339 times |

Creating an alert raises it, keyed by `key`: raising a key again updates the
alert and reactivates a dismissed one, and a suppressed key stays suppressed.
A raised user alert is also sent through the notification backends.
`PATCH {"state": "dismissed"}` acknowledges it, and dismisses it at its source
when the source can; `suppressed` ignores it for good; `active` reactivates
it. Security scans raise each open finding as an alert and dismiss it once
resolved, and the diagnostics reconcile raises every open audit finding as
an alert keyed `diag:<provider>:<id>` and dismisses it once it clears; see
[Audits](#audits). Filters:
`key`, `source`, `severity`, `actionable`, `audience`, `state`, `userId`.

The rows live in `dismissable_notifications`, declared as a `db::table::TableRow`
with `#[derive(SqlRow)]`; see [Table-backed resources](#table-backed-resources).

## Table-backed resources

A row type declares its table once:

```rust
#[derive(derive::SqlRow)]
#[sql(table = "models", key = "id")]
pub struct Model { ... }
```

`db::table::Table<R>` then gives `get`, `matching`, `all`, `insert`,
`upsert`, `update`, `set` and `delete`; no caller writes SQL or holds a
connection. Each field maps through its `ToSql`/`FromSql`; `db::text_column!`
stores a string enum and `db::json_column!` a JSON value. `#[sql(read_only)]`
marks a column the database fills. `#[sql(resource)]` also implements the
resource's `ResourceStore`, so its list, filter, sort and paging come from the
generated `Filter` and `SortKey` and run in SQL: each filter field is a bound
`WHERE` term, `q` is a `LIKE` over the `#[orca(search)]` columns, the sort key
is the `ORDER BY` with `id` breaking ties, and the cursor is a keyset on
(sort key, id), so a page reads only its own rows and stays stable while rows
are inserted. A filter on a sub-field or through `with`, or a sort over several
fields, cannot map to a column, and such a resource pages in memory with the
same keyset cursor.

## Audits

An audit is a diagnostics provider registered with
`contract::diagnostics::register_audit`. The diagnostics reconcile runs every
audit every 15 minutes and raises each finding as an alert; an audit that needs
a `ToolCtx` builds one with `contract::diagnostics::system_ctx()`, which the
daemon sets at startup, so the `DiagnosticsProvider` seam stays the same for
plugins.

| Provider | Finding id | Raised when |
|---|---|---|
| `storage-replication` | the relationship id | a replication relationship fails its declared mode |
| `backup-safety` | `<kind>:<instance>` | a backup fails shared storage, replication, checksum, test restore or 3-2-1 |
| `container-publish` | `<host>:<container>:<port>/<proto>` | a container port is published on every interface, or its bind is unknown |
| `disk-logs` | `<host>:disk.logs.<kind>:<subject>` | a log or disk-growth problem is found on the system |
| `media-series` | `<series>/<backend>` | a series misses sequence numbers |
| `media-parity` | `<source>:<id>/<backend>` | a title lacks one of its backend's formats |

## User

Collection `users`: `/v1/users`, `users_<verb>`, `orca users <verb>`; list,
get, create, patch, bulk patch, delete. Reads and writes need `admin`, and no
write grants a role above the caller's.

| Field | Meaning |
|---|---|
| `id` | the user's id; an invite's id while it is `invited` |
| `username` | the sign-in name; empty for an invite |
| `role` | `read-only`, `user`, `admin` or `super-admin` |
| `state` | `invited`, `active` or `disabled`; a disabled user cannot sign in and its sessions and tokens stop working |
| `email` | the contact address |
| `createdAt` | when it was created |
| `tokens` | the user's API tokens, without their secrets |
| `profiles` | the profiles the user owns or was given access to, with `owner`, `collaborator` or `viewer` access |
| `invite` | an invite's terms: who sent it, its note, uses and expiry |

A create with `state=invited` (the default) makes an invite and returns its
signup `link` once; `active` takes a `username` and a `password`. A patch sets
`role`, `state` (`active` or `disabled`), `email`, `profiles` (replacing every
granted profile) and `tokens` (the ids to keep; the rest are revoked). Delete
revokes an invite or removes a user; the last super-admin is never disabled or
deleted. Filters: `username`, `role`, `state`.

### Tokens

`POST /v1/users/{id}/tokens` (`users_tokens_create`, `orca users tokens create
--id <id> --name <name> --role <role>`) mints an API token for an active user
and returns its secret once. Its role is `super-admin`, `admin` or `read` and
never above the user's or the caller's. On a host with no tokens yet, a
loopback caller may mint the first one.

## Session

Singleton `sessions`: `/v1/sessions`, `sessions_<verb>`, `orca sessions
<verb>`; create and delete. Any caller may use them.

| Field | Meaning |
|---|---|
| `userId` | the signed-in user's id |
| `username` | the signed-in user's name |
| `role` | the user's role |
| `expiresAt` | when the session ends, 24 hours after it starts |

Create takes `username` and a write-only `password` (or `--password-stdin`),
signs the operator in on this host and keeps the session at
`$ORCA_HOME/session`, revoking the one it replaces. Delete signs it out and
removes the file. Credentials for providers such as Anthropic, GitHub and
Atlassian are secrets: create one with `orca secrets create` and grant it to a
user with a `user` grant.

## Device

Collection `devices`: `/v1/devices`, `devices_<verb>`, `orca devices <verb>`;
list, get, patch, bulk patch.

| Field | Meaning |
|---|---|
| `id` | the device's UUID, kept for as long as any of its identities is seen |
| `name` | the first name a provider reports, else its first identity |
| `kind` | `network`, `client`, `compute`, `storage`, `sensor`, `light`, `switch`, `media`, `peripheral` or `unknown` |
| `identities` | every stable identity reported for it, `<scheme>:<value>` |
| `manufacturer`, `model`, `mac`, `ip`, `area` | what the providers report |
| `provenance` | the provider that supplied each field |
| `sources` | every provider that reports it |
| `claimedBy` | the id of the user who owns it |

Reports from every device provider and the devices passed through to
workloads (identity `host:<workload>:<device>`) are merged: reports sharing any
identity are one device, and each field takes the first provider's value.
Providers are read every minute into a cache, so a list does no provider I/O.
A patch sets only `claimedBy`; an empty value releases it. Filters: `name`,
`kind`, `mac`, `ip`, `area`, `claimedBy`.

## Automation

Collection `automations`: `/v1/automations`, `automations_<verb>`, `orca
automations <verb>`; list, get, create, patch, bulk patch, delete.

| Field | Meaning |
|---|---|
| `id` | the automation's UUID |
| `name` | its unique name |
| `description` | free text |
| `enabled` | an automation that is off never runs |
| `mode` | `single`, `restart`, `queued` or `parallel`: what a trigger does while a run is going |
| `definition` | its triggers, conditions and actions in the provider's own format |

Automations are read from every automation provider (such as Home Assistant)
every minute into a cache, so a list does no provider I/O. A write is kept as
desired state and applied through every provider; one no provider holds carries
`automations.unrealized`. Filters: `name`, `enabled`, `health`.

## Area

Collection `areas`: `/v1/areas`, `areas_<verb>`, `orca areas <verb>`; list,
get, create, patch, bulk patch, delete.

| Field | Meaning |
|---|---|
| `id` | the area's UUID |
| `name` | its unique name |
| `kind` | `home`, `floor` or `room` |
| `parent` | the name of the area it is in; unset for a home |
| `parentId` | the id of that area |

Areas are read from every area provider (such as Home Assistant's floors and
areas) every minute into a cache, so a list does no provider I/O. A write is
kept as desired state and applied through every provider. An area holding
others is not deleted. Filters: `name`, `kind`, `parentId`, `health`.

## Seams

Plugins feed these resources by implementing seams. Each seam is registered as
a facet of the plugin through the plugin toolkit and called over the plugin ABI
as `<domain>.__backend.<provider>.<verb>`.

| Seam | Toolkit facet | Domain | ABI verbs | Feeds |
|---|---|---|---|---|
| `contract::route::RouteRealizer` | `route_realizer` | `route` | `realize {route, target}`, `withdraw <route>` | Route |
| `contract::network::NetworkProvider` | `network_provider` | `network` | `list`, `upsert <NetworkSegment>`, `remove {name}` | Network |
| `contract::network::RuleProvider` | `rule_provider` | `rule` | `list`, `upsert <ResolvedTrafficRule>`, `remove {name}` | Rule |
| `contract::network::ItemProvider<Item = DeviceReport>` | `device_provider` | `device` | `list` | Device |
| `contract::network::ItemProvider<Item = Automation>` | `automation_provider` | `automation` | `list`, `upsert <Automation>`, `remove {name}` | Automation |
| `contract::network::ItemProvider<Item = Area>` | `area_provider` | `area` | `list`, `upsert <Area>`, `remove {name}` | Area |

A route realizer declares the route kinds it handles (`fqdn`, `lan_v4`, ...) as
its capabilities. A network or rule provider lists what it holds and applies
writes where it decides; a rule provider receives each rule with
`fromAddresses` and `toAddresses` already resolved by core, where an empty side
means any address.

### ProviderRegistry

Each seam has one `contract::provider_registry::ProviderRegistry`
(`route::REALIZERS`, `network::NETWORKS`, `network::RULES`, `device::DEVICES`, `automation::AUTOMATIONS`, `area::AREAS`):

- A provider name may not contain `.`.
- A name belongs to the plugin that first registered it. The same plugin
  registering it again replaces its provider; another plugin is refused with
  `HeldByAnotherPlugin`.
- Unloading a plugin deregisters its providers.
- Every register and deregister notifies the registry's subscribers; the
  network and rule caches use this to drop what they hold and re-read.
