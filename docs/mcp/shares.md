# shares

## `shares_bulk_patch`

Plan a PATCH of every shares a filter matches, then apply the plan by `planId`.

REST: `PATCH /v1/shares` (`shares_bulk_patch`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `changes` | `ShareChanges or null` | no | The fields to set on every matched row; needed to plan. |
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `filter` | `BulkFilter_for_ShareFilter` | no | Which rows a bulk PATCH matches: the resource's typed filter, or every row with `all`. |
| `maxConcurrent` | `integer or null` | no | The most rows patched at once; 8 when omitted, and never more than 8. |
| `planId` | `string or null` | no | Apply this plan; the filter and changes are taken from it. |

### Output (`Mutation_for_BulkResult_for_ShareItem`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `BulkResult_for_ShareItem` | no | The result of applying a bulk PATCH plan: every frozen row, in the order it ran. |

## `shares_create`

Create shares; `dryRun` returns the plan.

REST: `POST /v1/shares` (`shares_create`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `backend` | `string` | yes |  |
| `credential` | `string or null or object` | no | Write-only: it is never returned. |
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `exported` | `boolean` | no |  |
| `fstype` | `string` | yes |  |
| `mesh` | `string or null` | no | The row's home mesh; this mesh when absent. |
| `name` | `string` | yes |  |
| `options` | `string` | no |  |
| `replication` | `string or null` | no |  |
| `routes` | `Route[]` | no | Repeatable: `--route kind=url` or a JSON object. |
| `syncTargets` | `SyncTargetSpec[]` | no |  |

### Output (`Mutation_for_ShareItem`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `ShareItem` | no | A share: what it serves, how it is reached, where it is mounted, whether it is exported to the fleet and the replication that gates its failover. |

## `shares_delete`

Delete shares; `dryRun` returns the plan.

REST: `DELETE /v1/shares/{id}` (`shares_delete`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `id` | `string (uuid)` | yes |  |
| `mesh` | `string or null` | no | The row's home mesh; this mesh when absent. |

### Output (`Mutation_for_ShareItem`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `ShareItem` | no | A share: what it serves, how it is reached, where it is mounted, whether it is exported to the fleet and the replication that gates its failover. |

## `shares_get`

Read shares.

REST: `GET /v1/shares/{id}` (`shares_get`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `id` | `string (uuid)` | yes |  |

### Output (`ShareItem`)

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

## `shares_list`

List shares: paged, searchable, filterable and sortable.

REST: `GET /v1/shares` (`shares_list`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `cursor` | `string or null` | no | Cursor from the previous page's `nextCursor`; omit for the first page. |
| `filter` | `ShareFilter` | no | The resource's typed filter. |
| `limit` | `integer or null` | no | Rows per page, 1 to 200; 50 when omitted. |
| `mesh` | `string or null` | no | Only rows whose home is this mesh. |
| `q` | `string or null` | no | Server-side search text. |
| `sort` | `Sort_for_ShareSortKey or null` | no |  |

### Output (`Page_for_Tagged_for_ShareItem`)

| Field | Type | Required | Description |
|---|---|---|---|
| `findings` | `Finding[]` | no | Findings about the collection as a whole, such as a provider that could not be read; per-item findings stay on each item. |
| `items` | `Tagged_for_ShareItem[]` | yes | Rows for this page (already limited to the effective page size). |
| `nextCursor` | `string or null` | no | Opaque cursor for the next page, or `None` if this is the last page. |
| `total` | `integer or null` | no | Total number of rows across all pages, when cheap to compute (in-memory lists). `None` when the source can't count without scanning. |

## `shares_patch`

Set fields of shares; `dryRun` returns the plan.

REST: `PATCH /v1/shares/{id}` (`shares_patch`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `backend` | `string or null` | no |  |
| `credential` | `string or null or object` | no | A new credential; an empty value removes it. Write-only: it is never returned. |
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `enabled` | `boolean or null` | no |  |
| `exported` | `boolean or null` | no |  |
| `fstype` | `string or null` | no |  |
| `id` | `string (uuid)` | yes |  |
| `mesh` | `string or null` | no | The row's home mesh; this mesh when absent. |
| `options` | `string or null` | no |  |
| `repair` | `string or null` | no | Repair permission drift on each route path served here, using the mode and owner sibling shares carry. A token already run changes nothing. |
| `replication` | `string or null` | no | The replication id; an empty value removes it. |
| `routes` | `array or null` | no | Replaces the routes. A route turned off is drained: this system's placements are released. |
| `syncTargets` | `array or null` | no | Replaces the sync targets. |

### Output (`Mutation_for_ShareItem`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `ShareItem` | no | A share: what it serves, how it is reached, where it is mounted, whether it is exported to the fleet and the replication that gates its failover. |
