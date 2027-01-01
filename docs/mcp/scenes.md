# scenes

## `scenes_bulk_patch`

Plan a PATCH of every scenes a filter matches, then apply the plan by `planId`.

REST: `PATCH /v1/scenes` (`scenes_bulk_patch`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `changes` | `SceneChanges or null` | no | The fields to set on every matched row; needed to plan. |
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `filter` | `BulkFilter_for_SceneFilter` | no | Which rows a bulk PATCH matches: the resource's typed filter, or every row with `all`. |
| `maxConcurrent` | `integer or null` | no | The most rows patched at once; 8 when omitted, and never more than 8. |
| `planId` | `string or null` | no | Apply this plan; the filter and changes are taken from it. |

### Output (`Mutation_for_BulkResult_for_Scene`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `BulkResult_for_Scene` | no | The result of applying a bulk PATCH plan: every frozen row, in the order it ran. |

## `scenes_create`

Create scenes; `dryRun` returns the plan.

REST: `POST /v1/scenes` (`scenes_create`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `areaId` | `string (uuid)` | yes |  |
| `brightness` | `integer (uint8)` | no |  |
| `colorTemp` | `integer or null` | no |  |
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `name` | `string` | yes |  |

### Output (`Mutation_for_Scene`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `Scene` | no | A saved lighting scene for one area. |

## `scenes_delete`

Delete scenes; `dryRun` returns the plan.

REST: `DELETE /v1/scenes/{id}` (`scenes_delete`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `id` | `string (uuid)` | yes |  |

### Output (`Mutation_for_Scene`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `Scene` | no | A saved lighting scene for one area. |

## `scenes_get`

Read scenes.

REST: `GET /v1/scenes/{id}` (`scenes_get`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `id` | `string (uuid)` | yes |  |

### Output (`Scene`)

| Field | Type | Required | Description |
|---|---|---|---|
| `active` | `boolean` | yes |  |
| `areaId` | `string (uuid)` | yes |  |
| `brightness` | `integer (uint8)` | yes |  |
| `colorTemp` | `integer or null` | no |  |
| `createdAt` | `Timestamp` | yes | UTC instant as an RFC 3339 string. |
| `id` | `string (uuid)` | yes |  |
| `name` | `string` | yes |  |

## `scenes_list`

List scenes: paged, searchable, filterable and sortable.

REST: `GET /v1/scenes` (`scenes_list`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `cursor` | `string or null` | no | Cursor from the previous page's `nextCursor`; omit for the first page. |
| `filter` | `SceneFilter` | no | The resource's typed filter. |
| `limit` | `integer or null` | no | Rows per page, 1 to 200; 50 when omitted. |
| `q` | `string or null` | no | Server-side search text. |
| `sort` | `Sort_for_SceneSortKey or null` | no |  |

### Output (`Page_for_Scene`)

| Field | Type | Required | Description |
|---|---|---|---|
| `findings` | `Finding[]` | no | Findings about the collection as a whole, such as a provider that could not be read; per-item findings stay on each item. |
| `items` | `Scene[]` | yes | Rows for this page (already limited to the effective page size). |
| `nextCursor` | `string or null` | no | Opaque cursor for the next page, or `None` if this is the last page. |
| `total` | `integer or null` | no | Total number of rows across all pages, when cheap to compute (in-memory lists). `None` when the source can't count without scanning. |

## `scenes_patch`

Set fields of scenes; `dryRun` returns the plan.

REST: `PATCH /v1/scenes/{id}` (`scenes_patch`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `active` | `boolean or null` | no |  |
| `areaId` | `string or null` | no |  |
| `brightness` | `integer or null` | no |  |
| `colorTemp` | `Nullable_uint16 or null` | no | The colour temperature; `null`, or an empty value, clears it. |
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `id` | `string (uuid)` | yes |  |
| `name` | `string or null` | no |  |

### Output (`Mutation_for_Scene`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `Scene` | no | A saved lighting scene for one area. |
