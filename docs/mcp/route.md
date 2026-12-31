# route

## `route_bulk_patch`

Plan a PATCH of every route a filter matches, then apply the plan by `planId`.

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `changes` | `RouteChanges or null` | no | The fields to set on every matched row; needed to plan. |
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `filter` | `BulkFilter_for_RouteFilter` | no | Which rows a bulk PATCH matches: the resource's typed filter, or every row with `all`. |
| `maxConcurrent` | `integer or null` | no | The most rows patched at once; 8 when omitted, and never more than 8. |
| `planId` | `string or null` | no | Apply this plan; the filter and changes are taken from it. |

## `route_create`

Create route; `dryRun` returns the plan.

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `fqdn` | `string or null` | no |  |
| `lan` | `string or null` | no |  |
| `proxy` | `RouteProxy or null` | no | The proxy upstream as JSON, e.g. `{"scheme":"http","port":32400}`. |
| `public` | `string or null` | no |  |
| `tailnet` | `string or null` | no |  |
| `target` | `string (uuid)` | yes | The id of the workload to publish. |

## `route_delete`

Delete route; `dryRun` returns the plan.

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `id` | `string (uuid)` | yes |  |

## `route_get`

Read route.

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `id` | `string (uuid)` | yes |  |

## `route_list`

List route: paged, searchable, filterable and sortable.

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `cursor` | `string or null` | no | Cursor from the previous page's `nextCursor`; omit for the first page. |
| `filter` | `RouteFilter` | no | The resource's typed filter. |
| `limit` | `integer or null` | no | Rows per page, 1 to 200; 50 when omitted. |
| `q` | `string or null` | no | Server-side search text. |
| `sort` | `Sort_for_RouteSortKey or null` | no |  |

## `route_patch`

Set fields of route; `dryRun` returns the plan.

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `fqdn` | `string or null` | no |  |
| `id` | `string (uuid)` | yes |  |
| `lan` | `string or null` | no |  |
| `proxy` | `RouteProxy or null` | no | The proxy upstream as JSON, e.g. `{"scheme":"http","port":32400}`. |
| `public` | `string or null` | no |  |
| `tailnet` | `string or null` | no |  |
