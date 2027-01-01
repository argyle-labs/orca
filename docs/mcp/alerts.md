# alerts

## `alerts_bulk_patch`

Plan a PATCH of every alerts a filter matches, then apply the plan by `planId`.

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `changes` | `AlertChanges or null` | no | The fields to set on every matched row; needed to plan. |
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `filter` | `BulkFilter_for_AlertFilter` | no | Which rows a bulk PATCH matches: the resource's typed filter, or every row with `all`. |
| `maxConcurrent` | `integer or null` | no | The most rows patched at once; 8 when omitted, and never more than 8. |
| `planId` | `string or null` | no | Apply this plan; the filter and changes are taken from it. |

## `alerts_create`

Create alerts; `dryRun` returns the plan.

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `actionable` | `boolean` | no |  |
| `body` | `string or null` | no |  |
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `fix` | `Fix or null` | no |  |
| `key` | `string` | yes |  |
| `severity` | `NotificationSeverity` | yes | Severity ladder. Ordered so `>= Error` is meaningful for audience routing. One of: `info`, `warn`, `error`, `critical`. |
| `source` | `string` | yes |  |
| `sourceRef` | `string or null` | no |  |
| `title` | `string` | yes |  |
| `userId` | `string or null` | no |  |

## `alerts_get`

Read alerts.

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `id` | `string (uuid)` | yes |  |

## `alerts_list`

List alerts: paged, searchable, filterable and sortable.

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `cursor` | `string or null` | no | Cursor from the previous page's `nextCursor`; omit for the first page. |
| `filter` | `AlertFilter` | no | The resource's typed filter. |
| `limit` | `integer or null` | no | Rows per page, 1 to 200; 50 when omitted. |
| `q` | `string or null` | no | Server-side search text. |
| `sort` | `Sort_for_AlertSortKey or null` | no |  |

## `alerts_patch`

Set fields of alerts; `dryRun` returns the plan.

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `id` | `string (uuid)` | yes |  |
| `state` | `NotificationState or null` | no | `dismissed` acknowledges it and dismisses it at its source when the source can; `suppressed` ignores it for good. One of: `active`, `dismissed`, `suppressed`. |
