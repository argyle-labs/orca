# instances

## `instances_bulk_patch`

Plan a PATCH of every instances a filter matches, then apply the plan by `planId`.

REST: `PATCH /v1/instances` (`instances_bulk_patch`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `changes` | `InstanceChanges or null` | no | The fields to set on every matched row; needed to plan. |
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `filter` | `BulkFilter_for_InstanceFilter` | no | Which rows a bulk PATCH matches: the resource's typed filter, or every row with `all`. |
| `maxConcurrent` | `integer or null` | no | The most rows patched at once; 8 when omitted, and never more than 8. |
| `planId` | `string or null` | no | Apply this plan; the filter and changes are taken from it. |

### Output (`Mutation_for_BulkResult_for_Instance`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `BulkResult_for_Instance` | no | The result of applying a bulk PATCH plan: every frozen row, in the order it ran. |

## `instances_create`

Create instances; `dryRun` returns the plan.

REST: `POST /v1/instances` (`instances_create`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `config` | `object` | yes |  |
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `enabled` | `boolean or null` | no |  |
| `name` | `string` | yes |  |
| `plugin` | `string` | yes |  |
| `secrets` | `map<string, SecretRefDecl>` | no |  |

### Output (`Mutation_for_Instance`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `Instance` | no | One configured instance of a plugin's service: its config, checked against the schema the plugin declares, and its secrets as references. |

## `instances_delete`

Delete instances; `dryRun` returns the plan.

REST: `DELETE /v1/instances/{id}` (`instances_delete`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `id` | `string (uuid)` | yes |  |

### Output (`Mutation_for_Instance`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `Instance` | no | One configured instance of a plugin's service: its config, checked against the schema the plugin declares, and its secrets as references. |

## `instances_get`

Read instances.

REST: `GET /v1/instances/{id}` (`instances_get`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `id` | `string (uuid)` | yes |  |

### Output (`Instance`)

| Field | Type | Required | Description |
|---|---|---|---|
| `config` | `any` | yes |  |
| `createdAt` | `Timestamp` | yes | UTC instant as an RFC 3339 string. |
| `enabled` | `boolean` | yes |  |
| `id` | `string (uuid)` | yes |  |
| `name` | `string` | yes |  |
| `plugin` | `string` | yes |  |
| `secrets` | `map<string, SecretRefDecl>` | no |  |
| `updatedAt` | `Timestamp` | yes | UTC instant as an RFC 3339 string. |

## `instances_list`

List instances: paged, searchable, filterable and sortable.

REST: `GET /v1/instances` (`instances_list`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `cursor` | `string or null` | no | Cursor from the previous page's `nextCursor`; omit for the first page. |
| `filter` | `InstanceFilter` | no | The resource's typed filter. |
| `limit` | `integer or null` | no | Rows per page, 1 to 200; 50 when omitted. |
| `q` | `string or null` | no | Server-side search text. |
| `sort` | `Sort_for_InstanceSortKey or null` | no |  |

### Output (`Page_for_Instance`)

| Field | Type | Required | Description |
|---|---|---|---|
| `findings` | `Finding[]` | no | Findings about the collection as a whole, such as a provider that could not be read; per-item findings stay on each item. |
| `items` | `Instance[]` | yes | Rows for this page (already limited to the effective page size). |
| `nextCursor` | `string or null` | no | Opaque cursor for the next page, or `None` if this is the last page. |
| `total` | `integer or null` | no | Total number of rows across all pages, when cheap to compute (in-memory lists). `None` when the source can't count without scanning. |

## `instances_patch`

Set fields of instances; `dryRun` returns the plan.

REST: `PATCH /v1/instances/{id}` (`instances_patch`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `config` | `object` | no |  |
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `enabled` | `boolean or null` | no |  |
| `id` | `string (uuid)` | yes |  |
| `name` | `string or null` | no |  |
| `secrets` | `object or null` | no |  |

### Output (`Mutation_for_Instance`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `Instance` | no | One configured instance of a plugin's service: its config, checked against the schema the plugin declares, and its secrets as references. |
