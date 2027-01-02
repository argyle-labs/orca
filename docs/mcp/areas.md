# areas

## `areas_bulk_patch`

Plan a PATCH of every areas a filter matches, then apply the plan by `planId`.

REST: `PATCH /v1/areas` (`areas_bulk_patch`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `changes` | `AreaChanges or null` | no | The fields to set on every matched row; needed to plan. |
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `filter` | `BulkFilter_for_AreaFilter` | no | Which rows a bulk PATCH matches: the resource's typed filter, or every row with `all`. |
| `maxConcurrent` | `integer or null` | no | The most rows patched at once; 8 when omitted, and never more than 8. |
| `planId` | `string or null` | no | Apply this plan; the filter and changes are taken from it. |

### Output (`Mutation_for_BulkResult_for_AreaItem`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `BulkResult_for_AreaItem` | no | The result of applying a bulk PATCH plan: every frozen row, in the order it ran. |

## `areas_create`

Create areas; `dryRun` returns the plan.

REST: `POST /v1/areas` (`areas_create`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `kind` | `AreaKind or null` | no | One of: `home`, `floor`, `room`, `unknown`. |
| `name` | `string` | yes | The area's unique name. |
| `parent` | `string or null` | no | The id or name of the parent; an empty value removes it. |

### Output (`Mutation_for_AreaItem`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `AreaItem` | no | A home, a floor or a room, linked to the area it is in by `parentId`. Writing one applies it through every registered area provider. |

## `areas_delete`

Delete areas; `dryRun` returns the plan.

REST: `DELETE /v1/areas/{id}` (`areas_delete`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `id` | `string (uuid)` | yes |  |

### Output (`Mutation_for_AreaItem`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `AreaItem` | no | A home, a floor or a room, linked to the area it is in by `parentId`. Writing one applies it through every registered area provider. |

## `areas_get`

Read areas.

REST: `GET /v1/areas/{id}` (`areas_get`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `id` | `string (uuid)` | yes |  |

### Output (`AreaItem`)

| Field | Type | Required | Description |
|---|---|---|---|
| `health` | `Health` | yes | The health carried by every resource: its state and its findings. |
| `id` | `string (uuid)` | yes |  |
| `kind` | `AreaKind` | no | Where an area sits in a home: the home, a floor of it, or a room on a floor. One of: `home`, `floor`, `room`, `unknown`. |
| `name` | `string` | no | The area's unique name. |
| `parent` | `string or null` | no | The name of the area this one is in; unset for a home. |
| `parentId` | `string or null` | no | The id of the area this one is in; `null` for a home. |

## `areas_list`

List areas: paged, searchable, filterable and sortable.

REST: `GET /v1/areas` (`areas_list`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `cursor` | `string or null` | no | Cursor from the previous page's `nextCursor`; omit for the first page. |
| `filter` | `AreaFilter` | no | The resource's typed filter. |
| `limit` | `integer or null` | no | Rows per page, 1 to 200; 50 when omitted. |
| `q` | `string or null` | no | Server-side search text. |
| `sort` | `Sort_for_AreaSortKey or null` | no |  |

### Output (`Page_for_AreaItem`)

| Field | Type | Required | Description |
|---|---|---|---|
| `findings` | `Finding[]` | no | Findings about the collection as a whole, such as a provider that could not be read; per-item findings stay on each item. |
| `items` | `AreaItem[]` | yes | Rows for this page (already limited to the effective page size). |
| `nextCursor` | `string or null` | no | Opaque cursor for the next page, or `None` if this is the last page. |
| `total` | `integer or null` | no | Total number of rows across all pages, when cheap to compute (in-memory lists). `None` when the source can't count without scanning. |

## `areas_patch`

Set fields of areas; `dryRun` returns the plan.

REST: `PATCH /v1/areas/{id}` (`areas_patch`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `id` | `string (uuid)` | yes |  |
| `kind` | `AreaKind or null` | no | One of: `home`, `floor`, `room`, `unknown`. |
| `name` | `string or null` | no | A new name; areas inside it follow it. |
| `parent` | `string or null` | no | The id or name of the parent; an empty value removes it. |

### Output (`Mutation_for_AreaItem`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `AreaItem` | no | A home, a floor or a room, linked to the area it is in by `parentId`. Writing one applies it through every registered area provider. |
