# devices

## `devices_bulk_patch`

Plan a PATCH of every devices a filter matches, then apply the plan by `planId`.

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `changes` | `DeviceChanges or null` | no | The fields to set on every matched row; needed to plan. |
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `filter` | `BulkFilter_for_DeviceFilter` | no | Which rows a bulk PATCH matches: the resource's typed filter, or every row with `all`. |
| `maxConcurrent` | `integer or null` | no | The most rows patched at once; 8 when omitted, and never more than 8. |
| `planId` | `string or null` | no | Apply this plan; the filter and changes are taken from it. |

## `devices_get`

Read devices.

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `id` | `string (uuid)` | yes |  |

## `devices_list`

List devices: paged, searchable, filterable and sortable.

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `cursor` | `string or null` | no | Cursor from the previous page's `nextCursor`; omit for the first page. |
| `filter` | `DeviceFilter` | no | The resource's typed filter. |
| `limit` | `integer or null` | no | Rows per page, 1 to 200; 50 when omitted. |
| `q` | `string or null` | no | Server-side search text. |
| `sort` | `Sort_for_DeviceSortKey or null` | no |  |

## `devices_patch`

Set fields of devices; `dryRun` returns the plan.

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `claimedBy` | `string or null` | no | The id of the user who owns the device; an empty value releases it. |
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `id` | `string (uuid)` | yes |  |
