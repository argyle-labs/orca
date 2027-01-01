# networks

## `networks_bulk_patch`

Plan a PATCH of every networks a filter matches, then apply the plan by `planId`.

REST: `PATCH /v1/networks` (`networks_bulk_patch`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `changes` | `NetworkChanges or null` | no | The fields to set on every matched row; needed to plan. |
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `filter` | `BulkFilter_for_NetworkFilter` | no | Which rows a bulk PATCH matches: the resource's typed filter, or every row with `all`. |
| `maxConcurrent` | `integer or null` | no | The most rows patched at once; 8 when omitted, and never more than 8. |
| `planId` | `string or null` | no | Apply this plan; the filter and changes are taken from it. |

### Output (`Mutation_for_BulkResult_for_NetworkItem`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `BulkResult_for_NetworkItem` | no | The result of applying a bulk PATCH plan: every frozen row, in the order it ran. |

## `networks_create`

Create networks; `dryRun` returns the plan.

REST: `POST /v1/networks` (`networks_create`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `name` | `string` | yes | The network's name; rules address it by this name. |
| `subnet` | `string or null` | no | The subnet in CIDR form; an empty value removes it. |
| `vlan` | `integer or null` | no | The VLAN tag, 1 to 4094; 0 removes the tag. |
| `wifi` | `WifiBroadcast or null` | no | The Wi-Fi as JSON, e.g. `{"ssid":"things"}`; an empty SSID removes it. |

### Output (`Mutation_for_NetworkItem`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `NetworkItem` | no | A network: its VLAN, its subnet and its Wi-Fi. Writing one applies it through every registered network provider, and each provider decides where it lands. |

## `networks_delete`

Delete networks; `dryRun` returns the plan.

REST: `DELETE /v1/networks/{id}` (`networks_delete`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `id` | `string (uuid)` | yes |  |

### Output (`Mutation_for_NetworkItem`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `NetworkItem` | no | A network: its VLAN, its subnet and its Wi-Fi. Writing one applies it through every registered network provider, and each provider decides where it lands. |

## `networks_get`

Read networks.

REST: `GET /v1/networks/{id}` (`networks_get`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `id` | `string (uuid)` | yes |  |

### Output (`NetworkItem`)

| Field | Type | Required | Description |
|---|---|---|---|
| `health` | `Health` | yes | The health carried by every resource: its state and its findings. |
| `id` | `string (uuid)` | yes |  |
| `name` | `string` | no | The network's name; rules address it by this name. |
| `subnet` | `string or null` | no | The subnet in CIDR form, e.g. `10.0.20.0/24`. |
| `vlan` | `integer or null` | no | The 802.1Q VLAN tag, 1 to 4094. |
| `wifi` | `WifiBroadcast or null` | no |  |

## `networks_list`

List networks: paged, searchable, filterable and sortable.

REST: `GET /v1/networks` (`networks_list`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `cursor` | `string or null` | no | Cursor from the previous page's `nextCursor`; omit for the first page. |
| `filter` | `NetworkFilter` | no | The resource's typed filter. |
| `limit` | `integer or null` | no | Rows per page, 1 to 200; 50 when omitted. |
| `q` | `string or null` | no | Server-side search text. |
| `sort` | `Sort_for_NetworkSortKey or null` | no |  |

### Output (`Page_for_NetworkItem`)

| Field | Type | Required | Description |
|---|---|---|---|
| `findings` | `Finding[]` | no | Findings about the collection as a whole, such as a provider that could not be read; per-item findings stay on each item. |
| `items` | `NetworkItem[]` | yes | Rows for this page (already limited to the effective page size). |
| `nextCursor` | `string or null` | no | Opaque cursor for the next page, or `None` if this is the last page. |
| `total` | `integer or null` | no | Total number of rows across all pages, when cheap to compute (in-memory lists). `None` when the source can't count without scanning. |

## `networks_patch`

Set fields of networks; `dryRun` returns the plan.

REST: `PATCH /v1/networks/{id}` (`networks_patch`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `id` | `string (uuid)` | yes |  |
| `name` | `string or null` | no | A new name; rules that use the network follow it. |
| `subnet` | `string or null` | no | The subnet in CIDR form; an empty value removes it. |
| `vlan` | `integer or null` | no | The VLAN tag, 1 to 4094; 0 removes the tag. |
| `wifi` | `WifiBroadcast or null` | no | The Wi-Fi as JSON, e.g. `{"ssid":"things"}`; an empty SSID removes it. |

### Output (`Mutation_for_NetworkItem`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `NetworkItem` | no | A network: its VLAN, its subnet and its Wi-Fi. Writing one applies it through every registered network provider, and each provider decides where it lands. |
