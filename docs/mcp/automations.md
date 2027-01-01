# automations

## `automations_bulk_patch`

Plan a PATCH of every automations a filter matches, then apply the plan by `planId`.

REST: `PATCH /v1/automations` (`automations_bulk_patch`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `changes` | `AutomationChanges or null` | no | The fields to set on every matched row; needed to plan. |
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `filter` | `BulkFilter_for_AutomationFilter` | no | Which rows a bulk PATCH matches: the resource's typed filter, or every row with `all`. |
| `maxConcurrent` | `integer or null` | no | The most rows patched at once; 8 when omitted, and never more than 8. |
| `planId` | `string or null` | no | Apply this plan; the filter and changes are taken from it. |

### Output (`Mutation_for_BulkResult_for_AutomationItem`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `BulkResult_for_AutomationItem` | no | The result of applying a bulk PATCH plan: every frozen row, in the order it ran. |

## `automations_create`

Create automations; `dryRun` returns the plan.

REST: `POST /v1/automations` (`automations_create`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `definition` | `string or null` | no | The definition in the provider's own format. |
| `description` | `string or null` | no | The description; an empty value removes it. |
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `enabled` | `boolean or null` | no |  |
| `mode` | `AutomationMode or null` | no | One of: `single`, `restart`, `queued`, `parallel`, `unknown`. |
| `name` | `string` | yes | The automation's unique name. |

### Output (`Mutation_for_AutomationItem`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `AutomationItem` | no | An automation kept by an automation provider. Writing one applies it through every registered automation provider. |

## `automations_delete`

Delete automations; `dryRun` returns the plan.

REST: `DELETE /v1/automations/{id}` (`automations_delete`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `id` | `string (uuid)` | yes |  |

### Output (`Mutation_for_AutomationItem`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `AutomationItem` | no | An automation kept by an automation provider. Writing one applies it through every registered automation provider. |

## `automations_get`

Read automations.

REST: `GET /v1/automations/{id}` (`automations_get`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `id` | `string (uuid)` | yes |  |

### Output (`AutomationItem`)

| Field | Type | Required | Description |
|---|---|---|---|
| `definition` | `string` | no | The triggers, conditions and actions in the provider's own format. |
| `description` | `string or null` | no |  |
| `enabled` | `boolean` | no | An automation that is off never runs. |
| `health` | `Health` | yes | The health carried by every resource: its state and its findings. |
| `id` | `string (uuid)` | yes |  |
| `mode` | `AutomationMode` | no | What an automation does when it triggers while a run is still going. One of: `single`, `restart`, `queued`, `parallel`, `unknown`. |
| `name` | `string` | no | The automation's unique name. |

## `automations_list`

List automations: paged, searchable, filterable and sortable.

REST: `GET /v1/automations` (`automations_list`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `cursor` | `string or null` | no | Cursor from the previous page's `nextCursor`; omit for the first page. |
| `filter` | `AutomationFilter` | no | The resource's typed filter. |
| `limit` | `integer or null` | no | Rows per page, 1 to 200; 50 when omitted. |
| `q` | `string or null` | no | Server-side search text. |
| `sort` | `Sort_for_AutomationSortKey or null` | no |  |

### Output (`Page_for_AutomationItem`)

| Field | Type | Required | Description |
|---|---|---|---|
| `findings` | `Finding[]` | no | Findings about the collection as a whole, such as a provider that could not be read; per-item findings stay on each item. |
| `items` | `AutomationItem[]` | yes | Rows for this page (already limited to the effective page size). |
| `nextCursor` | `string or null` | no | Opaque cursor for the next page, or `None` if this is the last page. |
| `total` | `integer or null` | no | Total number of rows across all pages, when cheap to compute (in-memory lists). `None` when the source can't count without scanning. |

## `automations_patch`

Set fields of automations; `dryRun` returns the plan.

REST: `PATCH /v1/automations/{id}` (`automations_patch`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `definition` | `string or null` | no | The definition in the provider's own format. |
| `description` | `string or null` | no | The description; an empty value removes it. |
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `enabled` | `boolean or null` | no |  |
| `id` | `string (uuid)` | yes |  |
| `mode` | `AutomationMode or null` | no | One of: `single`, `restart`, `queued`, `parallel`, `unknown`. |
| `name` | `string or null` | no | A new name. |

### Output (`Mutation_for_AutomationItem`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `AutomationItem` | no | An automation kept by an automation provider. Writing one applies it through every registered automation provider. |
