# devices

## `devices_bulk_patch`

Plan a PATCH of every devices a filter matches, then apply the plan by `planId`.

REST: `PATCH /v1/devices` (`devices_bulk_patch`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `changes` | `DeviceChanges or null` | no | The fields to set on every matched row; needed to plan. |
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `filter` | `BulkFilter_for_DeviceFilter` | no | Which rows a bulk PATCH matches: the resource's typed filter, or every row with `all`. |
| `maxConcurrent` | `integer or null` | no | The most rows patched at once; 8 when omitted, and never more than 8. |
| `planId` | `string or null` | no | Apply this plan; the filter and changes are taken from it. |

### Output (`Mutation_for_BulkResult_for_OrcaDevice`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `BulkResult_for_OrcaDevice` | no | The result of applying a bulk PATCH plan: every frozen row, in the order it ran. |

## `devices_get`

Read devices.

REST: `GET /v1/devices/{id}` (`devices_get`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `id` | `string (uuid)` | yes |  |

### Output (`OrcaDevice`)

| Field | Type | Required | Description |
|---|---|---|---|
| `area` | `string or null` | no | The provider's name for the device's area. |
| `claimedBy` | `string or null` | no | The id of the user who claimed the device. |
| `id` | `string (uuid)` | yes |  |
| `identities` | `string[]` | yes |  |
| `ip` | `string or null` | no |  |
| `kind` | `DeviceClass` | yes | What sort of thing a device is. One of: `network`, `client`, `compute`, `storage`, `sensor`, `light`, `switch`, `media`, `peripheral`, `unknown`. |
| `mac` | `string or null` | no |  |
| `manufacturer` | `string or null` | no |  |
| `model` | `string or null` | no |  |
| `name` | `string` | yes |  |
| `provenance` | `DeviceProvenance[]` | no | The provider that supplied each field. |
| `sources` | `string[]` | no | Every provider that reports the device. |

## `devices_list`

List devices: paged, searchable, filterable and sortable.

REST: `GET /v1/devices` (`devices_list`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `cursor` | `string or null` | no | Cursor from the previous page's `nextCursor`; omit for the first page. |
| `filter` | `DeviceFilter` | no | The resource's typed filter. |
| `limit` | `integer or null` | no | Rows per page, 1 to 200; 50 when omitted. |
| `q` | `string or null` | no | Server-side search text. |
| `sort` | `Sort_for_DeviceSortKey or null` | no |  |

### Output (`Page_for_OrcaDevice`)

| Field | Type | Required | Description |
|---|---|---|---|
| `findings` | `Finding[]` | no | Findings about the collection as a whole, such as a provider that could not be read; per-item findings stay on each item. |
| `items` | `OrcaDevice[]` | yes | Rows for this page (already limited to the effective page size). |
| `nextCursor` | `string or null` | no | Opaque cursor for the next page, or `None` if this is the last page. |
| `total` | `integer or null` | no | Total number of rows across all pages, when cheap to compute (in-memory lists). `None` when the source can't count without scanning. |

## `devices_patch`

Set fields of devices; `dryRun` returns the plan.

REST: `PATCH /v1/devices/{id}` (`devices_patch`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `claimedBy` | `string or null` | no | The id of the user who owns the device; an empty value releases it. |
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `id` | `string (uuid)` | yes |  |

### Output (`Mutation_for_OrcaDevice`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `OrcaDevice` | no | A physical or network device, merged across every provider that reports it by its stable identities. |
