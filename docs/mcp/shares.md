# shares

## `shares_bulk_patch`

Plan a PATCH of every shares a filter matches, then apply the plan by `planId`.

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `changes` | `ShareChanges or null` | no | The fields to set on every matched row; needed to plan. |
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `filter` | `BulkFilter_for_ShareFilter` | no | Which rows a bulk PATCH matches: the resource's typed filter, or every row with `all`. |
| `maxConcurrent` | `integer or null` | no | The most rows patched at once; 8 when omitted, and never more than 8. |
| `planId` | `string or null` | no | Apply this plan; the filter and changes are taken from it. |

## `shares_create`

Create shares; `dryRun` returns the plan.

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `backend` | `string` | yes |  |
| `credential` | `string or null or object` | no | Write-only: it is never returned. |
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `exported` | `boolean` | no |  |
| `fstype` | `string` | yes |  |
| `name` | `string` | yes |  |
| `options` | `string` | no |  |
| `replication` | `string or null` | no |  |
| `routes` | `Route[]` | no | Repeatable: `--route kind=url` or a JSON object. |
| `syncTargets` | `SyncTargetSpec[]` | no |  |

## `shares_delete`

Delete shares; `dryRun` returns the plan.

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `id` | `string (uuid)` | yes |  |

## `shares_get`

Read shares.

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `id` | `string (uuid)` | yes |  |

## `shares_list`

List shares: paged, searchable, filterable and sortable.

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `cursor` | `string or null` | no | Cursor from the previous page's `nextCursor`; omit for the first page. |
| `filter` | `ShareFilter` | no | The resource's typed filter. |
| `limit` | `integer or null` | no | Rows per page, 1 to 200; 50 when omitted. |
| `q` | `string or null` | no | Server-side search text. |
| `sort` | `Sort_for_ShareSortKey or null` | no |  |

## `shares_patch`

Set fields of shares; `dryRun` returns the plan.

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
| `options` | `string or null` | no |  |
| `repair` | `string or null` | no | Repair permission drift on each route path served here, using the mode and owner sibling shares carry. A token already run changes nothing. |
| `replication` | `string or null` | no | The replication id; an empty value removes it. |
| `routes` | `array or null` | no | Replaces the routes. A route turned off is drained: this system's placements are released. |
| `syncTargets` | `array or null` | no | Replaces the sync targets. |
