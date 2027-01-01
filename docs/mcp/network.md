# network

## `network_bulk_patch`

Plan a PATCH of every network a filter matches, then apply the plan by `planId`.

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `changes` | `NetworkChanges or null` | no | The fields to set on every matched row; needed to plan. |
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `filter` | `BulkFilter_for_NetworkFilter` | no | Which rows a bulk PATCH matches: the resource's typed filter, or every row with `all`. |
| `maxConcurrent` | `integer or null` | no | The most rows patched at once; 8 when omitted, and never more than 8. |
| `planId` | `string or null` | no | Apply this plan; the filter and changes are taken from it. |

## `network_create`

Create network; `dryRun` returns the plan.

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `name` | `string` | yes | The network's name; rules address it by this name. |
| `subnet` | `string or null` | no | The subnet in CIDR form; an empty value removes it. |
| `vlan` | `integer or null` | no | The VLAN tag, 1 to 4094; 0 removes the tag. |
| `wifi` | `WifiBroadcast or null` | no | The Wi-Fi as JSON, e.g. `{"ssid":"things"}`; an empty SSID removes it. |

## `network_delete`

Delete network; `dryRun` returns the plan.

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `id` | `string (uuid)` | yes |  |

## `network_get`

Read network.

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `id` | `string (uuid)` | yes |  |

## `network_list`

List network: paged, searchable, filterable and sortable.

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `cursor` | `string or null` | no | Cursor from the previous page's `nextCursor`; omit for the first page. |
| `filter` | `NetworkFilter` | no | The resource's typed filter. |
| `limit` | `integer or null` | no | Rows per page, 1 to 200; 50 when omitted. |
| `q` | `string or null` | no | Server-side search text. |
| `sort` | `Sort_for_NetworkSortKey or null` | no |  |

## `network_patch`

Set fields of network; `dryRun` returns the plan.

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `id` | `string (uuid)` | yes |  |
| `name` | `string or null` | no | A new name; rules that use the network follow it. |
| `subnet` | `string or null` | no | The subnet in CIDR form; an empty value removes it. |
| `vlan` | `integer or null` | no | The VLAN tag, 1 to 4094; 0 removes the tag. |
| `wifi` | `WifiBroadcast or null` | no | The Wi-Fi as JSON, e.g. `{"ssid":"things"}`; an empty SSID removes it. |
