# plugins

## `plugins_bulk_patch`

Plan a PATCH of every plugins a filter matches, then apply the plan by `planId`.

REST: `PATCH /v1/plugins` (`plugins_bulk_patch`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `changes` | `PluginChanges or null` | no | The fields to set on every matched row; needed to plan. |
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `filter` | `BulkFilter_for_PluginFilter` | no | Which rows a bulk PATCH matches: the resource's typed filter, or every row with `all`. |
| `maxConcurrent` | `integer or null` | no | The most rows patched at once; 8 when omitted, and never more than 8. |
| `planId` | `string or null` | no | Apply this plan; the filter and changes are taken from it. |

### Output (`Mutation_for_BulkResult_for_Plugin`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `BulkResult_for_Plugin` | no | The result of applying a bulk PATCH plan: every frozen row, in the order it ran. |

## `plugins_create`

Create plugins; `dryRun` returns the plan.

REST: `POST /v1/plugins` (`plugins_create`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `from` | `string` | yes | `catalog`: the entry name. `manifest`: the manifest's path, or its TOML text. |
| `source` | `PluginSource` | yes | Where a plugin is installed from. One of: `catalog`, `manifest`. |

### Output (`Mutation_for_Plugin`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `Plugin` | no | A plugin: its catalog entry joined with what is installed and loaded on this system. |

## `plugins_data_create`

Record one of the data of plugins by `id`.

REST: `POST /v1/plugins/{id}/data` (`plugins_data_create`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `id` | `string (uuid)` | yes |  |
| `key` | `string` | yes |  |
| `value` | `string or null` | no | The JSON to store; omit it to remove the entry. |

### Output (`Mutation_for_PluginDataWrite`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `PluginDataWrite` | no | Set or remove one value a plugin stores. |

## `plugins_data_list`

List the data of one of plugins by `id`, paged.

REST: `GET /v1/plugins/{id}/data` (`plugins_data_list`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `cursor` | `string or null` | no | Cursor from the previous page's `nextCursor`; omit for the first page. |
| `id` | `string (uuid)` | yes |  |
| `limit` | `integer or null` | no | Rows per page, 1 to 200; 50 when omitted. |

### Output (`Page_for_PluginDatum`)

| Field | Type | Required | Description |
|---|---|---|---|
| `findings` | `Finding[]` | no | Findings about the collection as a whole, such as a provider that could not be read; per-item findings stay on each item. |
| `items` | `PluginDatum[]` | yes | Rows for this page (already limited to the effective page size). |
| `nextCursor` | `string or null` | no | Opaque cursor for the next page, or `None` if this is the last page. |
| `total` | `integer or null` | no | Total number of rows across all pages, when cheap to compute (in-memory lists). `None` when the source can't count without scanning. |

## `plugins_delete`

Delete plugins; `dryRun` returns the plan.

REST: `DELETE /v1/plugins/{id}` (`plugins_delete`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `id` | `string (uuid)` | yes |  |

### Output (`Mutation_for_Plugin`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `Plugin` | no | A plugin: its catalog entry joined with what is installed and loaded on this system. |

## `plugins_get`

Read plugins.

REST: `GET /v1/plugins/{id}` (`plugins_get`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `id` | `string (uuid)` | yes |  |

### Output (`Plugin`)

| Field | Type | Required | Description |
|---|---|---|---|
| `enabled` | `boolean` | yes | Whether the plugin's tools are offered. |
| `id` | `string (uuid)` | yes |  |
| `installedVersion` | `string or null` | no | The running version, when loaded. |
| `loadError` | `PluginLoadError or null` | no | Why the installed plugin failed to load. |
| `name` | `string` | yes | The plugin's name, also the software it manages. |
| `pin` | `string or null` | no | The version fleet updates hold this plugin at. |
| `remedy` | `Remedy or null` | no | Cause and fixes when the plugin is installed but not loaded. |
| `sideloaded` | `boolean` | yes | Installed from a file rather than the catalog. |
| `status` | `PluginLoadStatus` | yes | Whether a plugin is installed and loaded here. One of: `loaded`, `notInstalled`, `installedNotLoaded`, `manifest`. |
| `toolCount` | `integer (uint)` | yes | How many tools the loaded plugin contributes. |

## `plugins_list`

List plugins: paged, searchable, filterable and sortable.

REST: `GET /v1/plugins` (`plugins_list`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `cursor` | `string or null` | no | Cursor from the previous page's `nextCursor`; omit for the first page. |
| `filter` | `PluginFilter` | no | The resource's typed filter. |
| `limit` | `integer or null` | no | Rows per page, 1 to 200; 50 when omitted. |
| `q` | `string or null` | no | Server-side search text. |
| `sort` | `Sort_for_PluginSortKey or null` | no |  |

### Output (`Page_for_Plugin`)

| Field | Type | Required | Description |
|---|---|---|---|
| `findings` | `Finding[]` | no | Findings about the collection as a whole, such as a provider that could not be read; per-item findings stay on each item. |
| `items` | `Plugin[]` | yes | Rows for this page (already limited to the effective page size). |
| `nextCursor` | `string or null` | no | Opaque cursor for the next page, or `None` if this is the last page. |
| `total` | `integer or null` | no | Total number of rows across all pages, when cheap to compute (in-memory lists). `None` when the source can't count without scanning. |

## `plugins_patch`

Set fields of plugins; `dryRun` returns the plan.

REST: `PATCH /v1/plugins/{id}` (`plugins_patch`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `enabled` | `boolean or null` | no | Offer or withhold the plugin's tools. |
| `id` | `string (uuid)` | yes |  |
| `pin` | `string or null` | no | Hold fleet updates at this version; an empty value releases the hold. |
| `version` | `string or null` | no | Update the plugin on this system to this version now. |

### Output (`Mutation_for_Plugin`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `Plugin` | no | A plugin: its catalog entry joined with what is installed and loaded on this system. |

## `plugins_updates_create`

Record one of the updates of plugins by `id`.

REST: `POST /v1/plugins/{id}/updates` (`plugins_updates_create`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `allSystems` | `boolean or null` | no | Update plugins on every system; each resolves its own versions. |
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `expectedDigests` | `AssetDigest[]` | no | The sha256 digests `version` was verified with on the rollout controller. When set, the downloaded plugin must match one of them. |
| `id` | `string (uuid)` | yes |  |
| `prereleases` | `Prereleases` | no | Include pre-release (`-rc`) tags when resolving the newest version. Off by default (stable only). One of: `exclude`, `include`. |
| `system` | `string or null` | no | System to update the plugin on. Omit for this system. |
| `unsigned` | `Unsigned` | no | Accept a release published without a `.minisig` signature. Development builds only. One of: `refuse`, `allow`. |
| `version` | `string or null` | no | Explicit version/tag to move to (e.g. `0.1.1-rc.2`). Omit for the newest release on the resolved channel (same semantics as an install). |

### Output (`Mutation_for_PluginUpdateOutput`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `PluginUpdateOutput` | no |  |
