# activities

## `activities_bulk_patch`

Plan a PATCH of every activities a filter matches, then apply the plan by `planId`.

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `changes` | `ActivityChanges or null` | no | The fields to set on every matched row; needed to plan. |
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `filter` | `BulkFilter_for_ActivityFilter` | no | Which rows a bulk PATCH matches: the resource's typed filter, or every row with `all`. |
| `maxConcurrent` | `integer or null` | no | The most rows patched at once; 8 when omitted, and never more than 8. |
| `planId` | `string or null` | no | Apply this plan; the filter and changes are taken from it. |

## `activities_get`

Read activities.

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `id` | `string (uuid)` | yes |  |

## `activities_list`

List activities: paged, searchable, filterable and sortable.

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `cursor` | `string or null` | no | Cursor from the previous page's `nextCursor`; omit for the first page. |
| `filter` | `ActivityFilter` | no | The resource's typed filter. |
| `limit` | `integer or null` | no | Rows per page, 1 to 200; 50 when omitted. |
| `q` | `string or null` | no | Server-side search text. |
| `sort` | `Sort_for_ActivitySortKey or null` | no |  |

## `activities_patch`

Set fields of activities; `dryRun` returns the plan.

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `confirmation` | `string or null` | no | Completing a plan: the phrase its `confirmation` asks for, when it is `typed`. |
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `id` | `string (uuid)` | yes |  |
| `secretValues` | `string[] or object` | no | Completing an action: the secret values it asks for, as `name=value`. Never returned or stored in a plan. |
| `state` | `ActivityTransition or null` | no | One of: `completed`, `dismissed`. |
| `values` | `string[]` | no | Completing an action: the plain values it asks for, as `name=value`. |
