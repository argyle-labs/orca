# automations

## `automations_bulk_patch`

Plan a PATCH of every automations a filter matches, then apply the plan by `planId`.

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `changes` | `AutomationChanges or null` | no | The fields to set on every matched row; needed to plan. |
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `filter` | `BulkFilter_for_AutomationFilter` | no | Which rows a bulk PATCH matches: the resource's typed filter, or every row with `all`. |
| `maxConcurrent` | `integer or null` | no | The most rows patched at once; 8 when omitted, and never more than 8. |
| `planId` | `string or null` | no | Apply this plan; the filter and changes are taken from it. |

## `automations_create`

Create automations; `dryRun` returns the plan.

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `definition` | `string or null` | no | The definition in the provider's own format. |
| `description` | `string or null` | no | The description; an empty value removes it. |
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `enabled` | `boolean or null` | no |  |
| `mode` | `AutomationMode or null` | no | One of: `single`, `restart`, `queued`, `parallel`, `unknown`. |
| `name` | `string` | yes | The automation's unique name. |

## `automations_delete`

Delete automations; `dryRun` returns the plan.

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `id` | `string (uuid)` | yes |  |

## `automations_get`

Read automations.

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `id` | `string (uuid)` | yes |  |

## `automations_list`

List automations: paged, searchable, filterable and sortable.

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `cursor` | `string or null` | no | Cursor from the previous page's `nextCursor`; omit for the first page. |
| `filter` | `AutomationFilter` | no | The resource's typed filter. |
| `limit` | `integer or null` | no | Rows per page, 1 to 200; 50 when omitted. |
| `q` | `string or null` | no | Server-side search text. |
| `sort` | `Sort_for_AutomationSortKey or null` | no |  |

## `automations_patch`

Set fields of automations; `dryRun` returns the plan.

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
