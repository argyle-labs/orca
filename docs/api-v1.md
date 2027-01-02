# API v1

The v1 API is a small set of typed resources. Each resource is one Rust type
declared with `#[orca::object(resource = ...)]`; that one declaration gives it a
REST route, an MCP tool and a CLI command with the same arguments and output.
Installing a plugin never adds an operation: plugins implement the seams below
and their data appears in these resources.

The plan for the resource model is in [the resource model](dev/resource-model.md).

## Surfaces

Each resource is served over REST, MCP and the CLI with the same arguments and output. The generated references list every path, tool and command: [REST](api/index.md), [MCP](mcp/index.md), [CLI](cli/index.md).

Every write takes `dryRun` (`?dryRun=true` on REST). A dry run returns
`{"kind": "plan", "plan": ExecutionPlan}` and changes nothing; a real write
returns `{"kind": "applied", "value": <item>}`. A dry run never answers
`applied`: a tool that does is refused with an error.

### Plans

A plan carries a `planId` when orca kept it. Completing that
[activity](#activity) applies exactly the plan shown, or refuses it as
`plan_stale` when the target changed since. An operation that takes or returns
a secret is never kept, so its plan has no `planId`; repeat it without
`dryRun` to apply it.

An edit lists what it changes in the change's `fields`: each has the dotted
`field`, and its `before` and `after` values. A secret field has
`secret: true` and no values.

### Errors

An error body has a `code`, a `message`, and where known:

- `field`: the field that failed, as a dotted path spelled as the API spells it.
- `remediation`: the steps that fix it. A refusal for a missing step-up or
  second factor says how to give it, to every caller. On other errors only
  admins and super-admins get the steps.

### Lists

A list pages with a cursor, searches with `q` and filters and sorts on the resource's typed fields. Without a sort a list uses the
resource's default order, which is by id unless the resource declares a default
key, and ties under any key break by id. Ids are UUIDv7, so id order is creation
order.

The cursor is opaque. It holds the sort key, the direction and the last row's
sort value and id, and the next page starts strictly after that row, so rows
inserted or deleted between pages never cause duplicates or skips. Send it with
the same `sort` it came from; a cursor from another key or direction, or one
that does not parse, fails with `invalid_field` on `cursor`.

### Bulk PATCH

A bulk patch runs in two steps:

1. Send a `filter` (or `filter.all=true`) and `changes`. orca selects the
   matching ids, freezes them with the changes and returns a plan with a
   `planId` that expires after 10 minutes. Only the caller who made the plan
   can use it. Each row's change lists its `fields`.
2. Send `{"planId": ...}` to apply it. With `dryRun` the plan is shown again
   and kept. Rows are patched in waves of at most 8 (`maxConcurrent` lowers
   that); after the first failure the remaining rows are reported `skipped`
   with the id that caused it. If any row changed since the plan was made,
   nothing is patched and the plan is refused as `plan_stale`.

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

A resource that declares the `watch` verb streams changes. `GET <list
path>?watch=true` upgrades to a WebSocket over the rows the query matches,
`GET <item path>?watch=true` watches one item, and the CLI's `orca <resource>
watch` prints each frame. The `watch` verb of each resource in
[`GET /v1/views`](views.md), and `x-orca-watch` in `openapi.json`, say which
resources serve it.

Each text message is a `Change<T>`: `cursor`, `op`, and, where they apply, the
row's `id` and the row as `value`.

| `op` | Means | Carries |
| --- | --- | --- |
| `upsert` | the row is new or changed | `id`, `value` |
| `delete` | the row is gone | `id` |
| `leave` | the row no longer matches the query | `id`, `value` |
| `resync` | the watcher fell behind: drop every row, they follow again | |
| `ready` | every row that matches now has been sent | |

`ready` comes once after the first rows, and again after the rows that follow a
`resync`. Every write through the API is announced, whichever resource stores
it.

When the session is missing, expired or revoked, the socket closes with code
`4401` and the reason `the session is no longer valid; sign in again`. Go to
sign-in instead of connecting again. Any other failure sends one error body
before the socket closes.

### Roles

A resource's reads need `any` and its writes need `admin` unless the resource
says otherwise below.

A refusal's message is generic and carries a `ref` to its audit record. Admins
and super-admins also get the reason in the error's `detail`.

## Topology

Fields, verbs and filters: [`topology`](api/topology.md).

One read-only graph of the fleet answered from the mesh cache: systems and
workloads of every kind, routes, networks with their VLANs, devices, shares
and service endpoints. Each node carries its `kind`, `status`, finding count,
the system and networks it sits on, its edges and a `link` to the resource
item it opens. A node sits on a network when one of its addresses falls in the
network's subnet.

## Settings

Fields, verbs and filters: [`settings`](api/settings.md).

Setting `configRepo` or `allowedRefs` needs `super-admin` and a caller on the
system itself. A workload can override `timezone`, `channel` and `autoUpdate`.

## Workload

Fields, verbs and filters: [`workloads`](api/workloads.md).

Everything orca runs or uses is a workload in one tree linked by `parent`:
machines, guests, containers, cloud and external services.

The `logs` sub-resource pages a member's logs newest first: the orca daemon log, then
the system journal.
Another member's logs are read on that member. Reading logs needs `admin`.

### Sub-resource lists

`sublist(<sub> = T)` in the resource's `#[orca::object]`, with a
`contract::resource::SubList` impl for `T`, gives it a paged sub-resource list.

## Route

Fields, verbs and filters: [`routes`](api/routes.md).

A route's id is its workload's id, so id order is the order the workloads were
created, not the order the routes were.

A write stores the names on the workload, then withdraws the names that went
away and registers the new ones through every route realizer that handles that
kind. Moving `lan` re-registers every name and re-resolves every rule that
names the workload. A realizer that fails leaves a finding on the returned
route.

## Network

Fields, verbs and filters: [`networks`](api/networks.md).

Changing a network's `subnet` or
`name` re-resolves and re-pushes every rule that uses it. Deleting a network
that a rule still uses is refused with a field error on `id` that names those
rules.

## Rule

Fields, verbs and filters: [`rules`](api/rules.md).

Rules name their peers by name or `id`; on write core records the target's
`id`, so a peer follows its network or workload across renames. Core resolves
each peer to addresses on every write: a workload to its LAN address, a
network to its subnet, the internet to any address. A peer that does not
resolve is refused with a field error on `from` or `to`.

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

Fields, verbs and filters: [`secrets`](api/secrets.md). Reads need `admin`, writes need
`super-admin`.

`value` is write-only: it is accepted by create and by a patch of one secret
and never returned.

### Reveals

A reveal returns the value. It needs
`super-admin`, a role that may reveal, and a non-empty `reason`. Every real
reveal, allowed or refused, is audited with the actor, the reason and the
outcome. A dry run returns a plan that carries no inputs.

## Model

Fields, verbs and filters: [`models`](api/models.md).

`apiKey` is write-only: create and a patch of one model accept it, and a patch
with an empty `apiKey` removes the stored key. An `anthropic` model without a
key carries the finding `models.no_api_key`. Every minute the daemon probes
each `lmstudio` and `ollama` server into a cache that `health` reads: a model
whose server did not answer carries `models.backend_unreachable`, and one its
server does not serve carries `models.not_served`.

## Share

Fields, verbs and filters: [`shares`](api/shares.md).

`credential` is write-only; a patch with an empty one removes it. A patch that
turns a route off drains it: convergence fails clients off it and, when the
placement's remount policy drains, this system's placements are released.

`PATCH {"repair": <uuid>}` repairs permission drift on every route path served
by the system that receives it, applying the mode and owner sibling shares
carry. Sending a token that already ran changes nothing. A placement on this
system whose writes are denied leaves the finding `shares.write_denied:<target>`
on the share. A share with placements cannot be deleted.

## Title

Fields, verbs and filters: [`titles`](api/titles.md).

A title is one work merged across every media backend that contributes units,
wanted lists or collections. Its id is stable: it is kept per media type and
canonical external id (or title and year when it has none).

The list is served from a cache refreshed every 5 minutes; a write refreshes
it. A backend that does not answer leaves `titles.backend_failed:<backend>` on
every title.

Creating a title requests it: every acquirer of its media type is asked to
want it (`externalIds` or `title`, `prefer`, `reject`, `searchNow`). Deleting a
title stops every acquirer wanting it; held copies are kept.

A patch's fields are in the [reference](api/titles.md#titles_patch). A failed request carries `titles.request_failed`.

## Activity

Fields, verbs and filters: [`activities`](api/activities.md). Reads and writes need `any`;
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
"dismissed"}` drops either without running anything.

## Alert

Fields, verbs and filters: [`alerts`](api/alerts.md).

Creating an alert raises it, keyed by `key`: raising a key again updates the
alert and reactivates a dismissed one, and a suppressed key stays suppressed.
A raised user alert is also sent through the notification backends.
`PATCH {"state": "dismissed"}` acknowledges it, and dismisses it at its source
when the source can; `suppressed` ignores it for good; `active` reactivates
it. Security scans raise each open finding as an alert and dismiss it once
resolved, and the diagnostics reconcile raises every open audit finding as
an alert keyed `diag:<provider>:<id>` and dismisses it once it clears; see
[Audits](#audits).

The rows live in `dismissable_notifications`, declared as a `db::table::TableRow`
with `#[derive(SqlRow)]`; see [Table-backed resources](#table-backed-resources).

## Table-backed resources

A row type declares its table once:

```rust
#[derive(orca::SqlRow)]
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

Fields, verbs and filters: [`users`](api/users.md). Reads and writes need `admin`, and no
write grants a role above the caller's.

A create with `state=invited` (the default) makes an invite and returns its
signup `link` once; `active` takes a `username` and a `password`. A patch sets
`role`, `state` (`active` or `disabled`), `email`, `profiles` (replacing every
granted profile) and `tokens` (the ids to keep; the rest are revoked). Delete
revokes an invite or removes a user; the last super-admin is never disabled or
deleted.

### Tokens

A token create mints an API token for an active user
and returns its secret once. Its role is `super-admin`, `admin` or `read` and
never above the user's or the caller's, and needs a `reason` and a
signed-in caller. A new host gets its first user through the bootstrap
token and sign-up, then that user mints tokens.

## Session

Fields, verbs and filters: [`sessions`](api/sessions.md). Any caller may use them.

Sign-in kinds, sign-out, step-up and second factor are in
[Authentication](auth.md). Credentials for providers such as Anthropic, GitHub
and Atlassian are secrets: create one as a secret and grant it to a user with a
`user` grant.

## Device

Fields, verbs and filters: [`devices`](api/devices.md).

Reports from every device provider and the devices passed through to
workloads (identity `host:<workload>:<device>`) are merged: reports sharing any
identity are one device, and each field takes the first provider's value.
Providers are read every minute into a cache, so a list does no provider I/O.
A patch sets only `claimedBy`; an empty value releases it.

## Automation

Fields, verbs and filters: [`automations`](api/automations.md).

Automations are read from every automation provider (such as Home Assistant)
every minute into a cache, so a list does no provider I/O. A write is kept as
desired state and applied through every provider; one no provider holds carries
`automations.unrealized`.

## Area

Fields, verbs and filters: [`areas`](api/areas.md).

Areas are read from every area provider (such as Home Assistant's floors and
areas) every minute into a cache, so a list does no provider I/O. A write is
kept as desired state and applied through every provider. An area holding
others is not deleted.

A write's `parent` takes the parent's id or its name. A read returns the name
in `parent` and the id in `parentId`.

## Other resources

Fields, verbs and filters: [`accounts`](api/accounts.md),
[`certs`](api/certs.md), [`plugins`](api/plugins.md),
[`profiles`](api/profiles.md), [`signup`](api/signup.md),
[`systems`](api/systems.md).

## Seams

Plugins feed these resources by implementing seams. Each seam is registered as
a facet of the plugin through the plugin toolkit and called over the plugin ABI
as `<domain>.__backend.<provider>.<verb>`.

The seams, their facets and ABI verbs are in the [seam reference](seams/index.md).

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
