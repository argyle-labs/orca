# shares

A row tagged with the mesh it lives in.

## Operations

### `shares_list`

List shares: paged, searchable, filterable and sortable.

| Method | Path | Operation | Needs |
|---|---|---|---|
| `GET` | `/v1/shares` | `shares_list` | — |

#### Parameters

| Name | In | Type | Required | Description |
|---|---|---|---|---|
| `cursor` | query | `string or null` | no | Cursor from the previous page's `nextCursor`; omit for the first page. |
| `limit` | query | `integer or null` | no | Rows per page, 1 to 200; 50 when omitted. |
| `q` | query | `string or null` | no | Server-side search text. |
| `filter` | query | `object` | no | Which shares a list returns. |
| `sort` | query | `Sort_for_ShareSortKey or null` | no |  |
| `mesh` | query | `string or null` | no | Only rows whose home is this mesh. |
| `watch` | query | `boolean` | no |  |

#### Response 200 (`Page_for_Tagged_for_ShareItem`)

| Field | Type | Required | Description |
|---|---|---|---|
| `findings` | `Finding[]` | no | Findings about the collection as a whole, such as a provider that could not be read; per-item findings stay on each item. |
| `items` | `Tagged_for_ShareItem[]` | yes | Rows for this page (already limited to the effective page size). |
| `nextCursor` | `string or null` | no | Opaque cursor for the next page, or `None` if this is the last page. |
| `total` | `integer or null` | no | Total number of rows across all pages, when cheap to compute (in-memory lists). `None` when the source can't count without scanning. |

#### Errors

| Status | Description | Type |
|---|---|---|
| `101` | With `watch=true`, a WebSocket; each text message is one of these frames. Close code 4401 means the session is no longer valid: sign in again. | `Change_for_ShareItem` |
| `4XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |
| `5XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |

### `shares_create`

Create shares; `dryRun` returns the plan.

| Method | Path | Operation | Needs |
|---|---|---|---|
| `POST` | `/v1/shares` | `shares_create` | — |

#### Parameters

| Name | In | Type | Required | Description |
|---|---|---|---|---|
| `dryRun` | query | `boolean` | no |  |

#### Request (`Homed_for_ShareDraft`)

| Field | Type | Required | Description |
|---|---|---|---|
| `backend` | `string` | yes |  |
| `credential` | `string or null` | no | Write-only: it is never returned. |
| `exported` | `boolean` | no |  |
| `fstype` | `string` | yes |  |
| `mesh` | `string or null` | no | The row's home mesh; this mesh when absent. |
| `name` | `string` | yes |  |
| `options` | `string` | no |  |
| `replication` | `string or null` | no |  |
| `routes` | `Route[]` | no | Repeatable: `--route kind=url` or a JSON object. |
| `syncTargets` | `SyncTargetSpec[]` | no |  |

#### Response 200 (`Mutation_for_ShareItem`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `ShareItem` | no | A share: what it serves, how it is reached, where it is mounted, whether it is exported to the fleet and the replication that gates its failover. |

#### Errors

| Status | Description | Type |
|---|---|---|
| `4XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |
| `5XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |

### `shares_bulk_patch`

Plan a PATCH of every shares a filter matches, then apply the plan by `planId`.

| Method | Path | Operation | Needs |
|---|---|---|---|
| `PATCH` | `/v1/shares` | `shares_bulk_patch` | — |

#### Parameters

| Name | In | Type | Required | Description |
|---|---|---|---|---|
| `dryRun` | query | `boolean` | no |  |

#### Request (`BulkPatchArgs_for_ShareFilter_and_ShareChanges_changes`)

| Field | Type | Required | Description |
|---|---|---|---|
| `changes` | `ShareChanges or null` | no | The fields to set on every matched row; needed to plan. |
| `filter` | `BulkFilter_for_ShareFilter` | no | Which rows a bulk PATCH matches: the resource's typed filter, or every row with `all`. |
| `maxConcurrent` | `integer or null` | no | The most rows patched at once; 8 when omitted, and never more than 8. |
| `planId` | `string or null` | no | Apply this plan; the filter and changes are taken from it. |

#### Response 200 (`Mutation_for_BulkResult_for_ShareItem`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `BulkResult_for_ShareItem` | no | The result of applying a bulk PATCH plan: every frozen row, in the order it ran. |

#### Errors

| Status | Description | Type |
|---|---|---|
| `4XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |
| `5XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |

### `shares_get`

Read shares.

| Method | Path | Operation | Needs |
|---|---|---|---|
| `GET` | `/v1/shares/{id}` | `shares_get` | — |

#### Parameters

| Name | In | Type | Required | Description |
|---|---|---|---|---|
| `id` | path | `string` | yes |  |
| `watch` | query | `boolean` | no |  |

#### Response 200 (`ShareItem`)

| Field | Type | Required | Description |
|---|---|---|---|
| `backend` | `string` | yes |  |
| `credentialMasked` | `string or null` | no | The stored credential, masked; absent when none is stored. |
| `enabled` | `boolean` | yes |  |
| `exported` | `boolean` | yes | The share is exported to every system of the fleet. |
| `fstype` | `string` | yes | The filesystem type a mount uses, e.g. `nfs4` or `cifs`. |
| `health` | `Health` | yes | The health carried by every resource: its state and its findings. |
| `id` | `string (uuid)` | yes |  |
| `mounts` | `ShareMount[]` | yes | Every placement of this share. |
| `name` | `string` | yes |  |
| `options` | `string` | yes |  |
| `repaired` | `string or null` | no | The token of the last permission repair that ran. |
| `replication` | `string or null` | no | The replication whose observed health gates this share's failover. |
| `routes` | `Routes` | yes | The routes a mount fails over between, in order. |
| `syncTargets` | `SyncTargetSpec[]` | yes |  |

#### Errors

| Status | Description | Type |
|---|---|---|
| `101` | With `watch=true`, a WebSocket; each text message is one of these frames. Close code 4401 means the session is no longer valid: sign in again. | `Change_for_ShareItem` |
| `4XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |
| `5XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |

### `shares_patch`

Set fields of shares; `dryRun` returns the plan.

| Method | Path | Operation | Needs |
|---|---|---|---|
| `PATCH` | `/v1/shares/{id}` | `shares_patch` | — |

#### Parameters

| Name | In | Type | Required | Description |
|---|---|---|---|---|
| `id` | path | `string` | yes |  |
| `dryRun` | query | `boolean` | no |  |

#### Request (`Homed_for_PatchArgs_for_ShareKey_and_ShareChanges_changes`)

| Field | Type | Required | Description |
|---|---|---|---|
| `backend` | `string or null` | no |  |
| `credential` | `string or null` | no | A new credential; an empty value removes it. Write-only: it is never returned. |
| `enabled` | `boolean or null` | no |  |
| `exported` | `boolean or null` | no |  |
| `fstype` | `string or null` | no |  |
| `mesh` | `string or null` | no | The row's home mesh; this mesh when absent. |
| `options` | `string or null` | no |  |
| `repair` | `string or null` | no | Repair permission drift on each route path served here, using the mode and owner sibling shares carry. A token already run changes nothing. |
| `replication` | `string or null` | no | The replication id; an empty value removes it. |
| `routes` | `array or null` | no | Replaces the routes. A route turned off is drained: this system's placements are released. |
| `syncTargets` | `array or null` | no | Replaces the sync targets. |

#### Response 200 (`Mutation_for_ShareItem`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `ShareItem` | no | A share: what it serves, how it is reached, where it is mounted, whether it is exported to the fleet and the replication that gates its failover. |

#### Errors

| Status | Description | Type |
|---|---|---|
| `4XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |
| `5XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |

### `shares_delete`

Delete shares; `dryRun` returns the plan.

| Method | Path | Operation | Needs |
|---|---|---|---|
| `DELETE` | `/v1/shares/{id}` | `shares_delete` | — |

#### Parameters

| Name | In | Type | Required | Description |
|---|---|---|---|---|
| `id` | path | `string` | yes |  |
| `mesh` | query | `string or null` | no | The row's home mesh; this mesh when absent. |
| `dryRun` | query | `boolean` | no |  |

#### Response 200 (`Mutation_for_ShareItem`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `ShareItem` | no | A share: what it serves, how it is reached, where it is mounted, whether it is exported to the fleet and the replication that gates its failover. |

#### Errors

| Status | Description | Type |
|---|---|---|
| `4XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |
| `5XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |

## Types

### `BulkFilter_for_ShareFilter`

Which rows a bulk PATCH matches: the resource's typed filter, or every row with `all`.

| Field | Type | Required | Description |
|---|---|---|---|
| `all` | `boolean` | no | Match every row; required when no filter field is set. |
| `backend` | `string or null` | no |  |
| `enabled` | `boolean or null` | no |  |
| `exported` | `boolean or null` | no |  |
| `fstype` | `string or null` | no |  |
| `health` | `HealthState or null` | no | One of: `ok`, `degraded`, `down`, `unknown`. |
| `name` | `string or null` | no |  |
| `replication` | `string or null` | no |  |

### `BulkResult_for_ShareItem`

The result of applying a bulk PATCH plan: every frozen row, in the order it ran.

| Field | Type | Required | Description |
|---|---|---|---|
| `items` | `BulkItem_for_ShareItem[]` | yes |  |

### `ExecutionPlan`

What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes.

| Field | Type | Required | Description |
|---|---|---|---|
| `changes` | `PlannedChange[]` | no | The changes this verb would make. **Empty means "this verb has not implemented plan detail yet"**, NOT "nothing would change" — those are very different claims and a UI must not present the first as the second. `detailed` disambiguates them. |
| `confirmation` | `Confirmation` | no | What the operator must do before `activities.patch` runs the plan. |
| `detailed` | `boolean` | yes | Whether `changes` is a real enumeration. False = the generic gate response; the verb refused nothing, it simply cannot yet describe itself. |
| `dryRun` | `boolean` | yes | Always `true`. Nothing was changed. |
| `expiresAt` | `Timestamp or null` | no | When `activities.patch` starts answering `plan_expired`. |
| `howToExecute` | `string` | yes | How to actually apply it. |
| `inputs` | `JsonAny` | yes | The arguments as received, echoed so an operator can confirm the inputs before opting in, with every secret-shaped field redacted (the key is kept, the value replaced — see [`ExecutionPlan::generic`]). Free-form by nature — it is whatever this verb's Args are — which is what `JsonAny` is for. |
| `planId` | `string or null` | no | Pass to `activities.patch` to run exactly this plan. Absent when the plan was not recorded, e.g. on a nested call. |
| `reaches` | `string[]` | no | The api-surface ops applying the plan may call. |
| `refusals` | `PlanRefusal[]` | no |  |
| `replay` | `JsonAny or null` | no | The exact args `activities.patch` replays, for a verb that pins what it planned instead of deciding again. Absent means the call's own args. |
| `revision` | `string or null` | no | Fingerprint of the target's settable fields when it was planned; applying the plan refuses if they changed since. |
| `risk` | `Risk` | no | Ordered `Low < Medium < High`. Only `High` is ever declared explicitly; derivation never produces it. One of: `low`, `medium`, `high`. |
| `summary` | `string` | yes | One-line human summary of the intent. |
| `tool` | `string` | yes | Canonical `<domain>.<verb>` name of the tool that was planned. |

### `Finding`

One diagnosed condition, deduplicated by `(source, kind, subject)`. Stored as an alert that resolves in place once the condition clears.

| Field | Type | Required | Description |
|---|---|---|---|
| `cause` | `string` | yes |  |
| `detail` | `string` | no |  |
| `kind` | `FindingKind` | yes | What is wrong; one of the kinds its source declared. |
| `remediation` | `Remediation[]` | no | The ways out. An automatic one is applied by planning its tool and applying the plan with `activities.patch`. |
| `severity` | `DiagnosticSeverity` | yes | How serious a [`Finding`] is. Ordered least→most severe. One of: `ok`, `info`, `warn`, `crit`. |
| `source` | `string` | no |  |
| `subject` | `string` | yes |  |

### `Health`

The health carried by every resource: its state and its findings.

| Field | Type | Required | Description |
|---|---|---|---|
| `findings` | `Finding[]` | no |  |
| `state` | `HealthState` | yes | Overall health of a resource. One of: `ok`, `degraded`, `down`, `unknown`. |

### `Route`

One reachable path to an addressable thing. The URL is reconstructed at resolve time as `scheme://value[:port]` — the pieces are stored separately so there is no scalar URL to drift, and so a per-plugin scheme (a websocket `ws://`, a unix socket) is data, not hardcoded logic.

| Field | Type | Required | Description |
|---|---|---|---|
| `enabled` | `boolean` | no | When `false`, resolvers skip this entry without probing. |
| `kind` | `string` | yes | Network-path label driving priority + operator intent: `lan_v4` \| `lan_v6` \| `tailscale_v4` \| `tailscale_v6` \| `fqdn` \| `unix`. |
| `kindLabel` | `string or null` | no | Human display label for the path, when the mesh has one. |
| `lastSeenAt` | `Timestamp or null` | no | When this route was last observed reachable, when tracked. |
| `path` | `string or null` | no | Export / share path on the server, for a route that addresses a mount source rather than an HTTP endpoint. An NFS `host:/export` source folds to `value = host`, `path = "/export"`; an SMB `//server/share` to `value = server`, `path = "/share"`. `None` for endpoint/mesh routes, which have no export path. |
| `port` | `integer or null` | no | Port, when applicable. `None` for schemeless mesh entries that carry the port elsewhere, or for unix sockets. |
| `register` | `boolean` | no | Desired-state intent: when `true`, orca should *realize* this route in the world via the route-realization capability — fanning it out to every registered realizer that handles its kind (an `fqdn` to Caddy + AdGuard + Tailscale DNS; an ip/address to an OPNsense static route). A descriptive route (a learned peer/topology address) leaves this `false` and is never registered; only a route a consumer explicitly asks to register sets it. |
| `scheme` | `string or null` | no | Transport scheme: `http` \| `https` \| `ws` \| `wss` \| `unix` \| … . `None` for mesh peers (dialed by `value:port`, no URL scheme). |
| `source` | `string or null` | no | How this route was learned (`mdns`, `proxmox`, `autodetect`, …). |
| `value` | `string` | yes | The BARE host / IP (or filesystem path when `kind`/`scheme` = `unix`). Never a full URL — no scheme, no port. |

### `ShareChanges`

The share fields to set; every omitted field is left as it is.

| Field | Type | Required | Description |
|---|---|---|---|
| `backend` | `string or null` | no |  |
| `credential` | `string or null` | no | A new credential; an empty value removes it. Write-only: it is never returned. |
| `enabled` | `boolean or null` | no |  |
| `exported` | `boolean or null` | no |  |
| `fstype` | `string or null` | no |  |
| `options` | `string or null` | no |  |
| `repair` | `string or null` | no | Repair permission drift on each route path served here, using the mode and owner sibling shares carry. A token already run changes nothing. |
| `replication` | `string or null` | no | The replication id; an empty value removes it. |
| `routes` | `array or null` | no | Replaces the routes. A route turned off is drained: this system's placements are released. |
| `syncTargets` | `array or null` | no | Replaces the sync targets. |

### `ShareMount`

A placement of the share on a system.

| Field | Type | Required | Description |
|---|---|---|---|
| `enabled` | `boolean` | yes |  |
| `host` | `string` | yes |  |
| `id` | `string` | yes |  |
| `target` | `string` | yes |  |

### `SyncTargetSpec`

| Field | Type | Required | Description |
|---|---|---|---|
| `method` | `string` | yes |  |
| `source` | `string` | yes |  |
| `target` | `string` | yes |  |

### `Tagged_for_ShareItem`

A row tagged with the mesh it lives in.

| Field | Type | Required | Description |
|---|---|---|---|
| `backend` | `string` | yes |  |
| `credentialMasked` | `string or null` | no | The stored credential, masked; absent when none is stored. |
| `enabled` | `boolean` | yes |  |
| `exported` | `boolean` | yes | The share is exported to every system of the fleet. |
| `fstype` | `string` | yes | The filesystem type a mount uses, e.g. `nfs4` or `cifs`. |
| `health` | `Health` | yes | The health carried by every resource: its state and its findings. |
| `id` | `string (uuid)` | yes |  |
| `mesh` | `string` | yes | The row's home mesh; writes go there. |
| `mounts` | `ShareMount[]` | yes | Every placement of this share. |
| `name` | `string` | yes |  |
| `options` | `string` | yes |  |
| `repaired` | `string or null` | no | The token of the last permission repair that ran. |
| `replication` | `string or null` | no | The replication whose observed health gates this share's failover. |
| `routes` | `Routes` | yes | The routes a mount fails over between, in order. |
| `syncTargets` | `SyncTargetSpec[]` | yes |  |

## Example

```sh
curl -H "Authorization: Bearer $ORCA_TOKEN" "$ORCA_URL/v1/shares"
```
