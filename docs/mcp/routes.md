# routes

## `routes_bulk_patch`

Plan a PATCH of every routes a filter matches, then apply the plan by `planId`.

REST: `PATCH /v1/routes` (`routes_bulk_patch`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `changes` | `RouteChanges or null` | no | The fields to set on every matched row; needed to plan. |
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `filter` | `BulkFilter_for_RouteFilter` | no | Which rows a bulk PATCH matches: the resource's typed filter, or every row with `all`. |
| `maxConcurrent` | `integer or null` | no | The most rows patched at once; 8 when omitted, and never more than 8. |
| `planId` | `string or null` | no | Apply this plan; the filter and changes are taken from it. |

### Output (`Mutation_for_BulkResult_for_WorkloadRoute`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `BulkResult_for_WorkloadRoute` | no | The result of applying a bulk PATCH plan: every frozen row, in the order it ran. |

## `routes_create`

Create routes; `dryRun` returns the plan.

REST: `POST /v1/routes` (`routes_create`)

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

### Output (`Mutation_for_WorkloadRoute`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `WorkloadRoute` | no | The names a workload is published under and the LAN address they point at. Writing one publishes its DNS records, proxy entries and port forwards through every registered realizer. |

## `routes_delete`

Delete routes; `dryRun` returns the plan.

REST: `DELETE /v1/routes/{id}` (`routes_delete`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `id` | `string (uuid)` | yes |  |

### Output (`Mutation_for_WorkloadRoute`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `WorkloadRoute` | no | The names a workload is published under and the LAN address they point at. Writing one publishes its DNS records, proxy entries and port forwards through every registered realizer. |

## `routes_get`

Read routes.

REST: `GET /v1/routes/{id}` (`routes_get`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `id` | `string (uuid)` | yes |  |

### Output (`WorkloadRoute`)

| Field | Type | Required | Description |
|---|---|---|---|
| `fqdn` | `string or null` | no | The internal DNS name, e.g. `plex.home.example`. |
| `health` | `Health` | yes | The health carried by every resource: its state and its findings. |
| `id` | `string (uuid)` | yes | The id of the workload this route publishes. |
| `lan` | `string or null` | no | The LAN host or IP the names resolve to and the proxy forwards to. |
| `proxy` | `RouteProxy or null` | no |  |
| `public` | `string or null` | no | The public DNS name; set means it is reachable from the internet. |
| `tailnet` | `string or null` | no | The name on the tailnet. |
| `target` | `string (uuid)` | yes | The workload this route publishes; the same as `id`. |

## `routes_list`

List routes: paged, searchable, filterable and sortable.

REST: `GET /v1/routes` (`routes_list`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `cursor` | `string or null` | no | Cursor from the previous page's `nextCursor`; omit for the first page. |
| `filter` | `RouteFilter` | no | The resource's typed filter. |
| `limit` | `integer or null` | no | Rows per page, 1 to 200; 50 when omitted. |
| `q` | `string or null` | no | Server-side search text. |
| `sort` | `Sort_for_RouteSortKey or null` | no |  |

### Output (`Page_for_WorkloadRoute`)

| Field | Type | Required | Description |
|---|---|---|---|
| `findings` | `Finding[]` | no | Findings about the collection as a whole, such as a provider that could not be read; per-item findings stay on each item. |
| `items` | `WorkloadRoute[]` | yes | Rows for this page (already limited to the effective page size). |
| `nextCursor` | `string or null` | no | Opaque cursor for the next page, or `None` if this is the last page. |
| `total` | `integer or null` | no | Total number of rows across all pages, when cheap to compute (in-memory lists). `None` when the source can't count without scanning. |

## `routes_patch`

Set fields of routes; `dryRun` returns the plan.

REST: `PATCH /v1/routes/{id}` (`routes_patch`)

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

### Output (`Mutation_for_WorkloadRoute`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `WorkloadRoute` | no | The names a workload is published under and the LAN address they point at. Writing one publishes its DNS records, proxy entries and port forwards through every registered realizer. |
