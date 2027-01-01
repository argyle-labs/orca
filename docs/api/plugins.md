# plugins

A plugin: its catalog entry joined with what is installed and loaded on this system.

## Operations

### `plugins_list`

List plugins: paged, searchable, filterable and sortable.

| Method | Path | Operation | Needs |
|---|---|---|---|
| `GET` | `/v1/plugins` | `plugins_list` | — |

#### Parameters

| Name | In | Type | Required | Description |
|---|---|---|---|---|
| `cursor` | query | `string or null` | no | Cursor from the previous page's `nextCursor`; omit for the first page. |
| `limit` | query | `integer or null` | no | Rows per page, 1 to 200; 50 when omitted. |
| `q` | query | `string or null` | no | Server-side search text. |
| `filter` | query | `object` | no | Which plugins a list returns. |
| `sort` | query | `Sort_for_PluginSortKey or null` | no |  |
| `watch` | query | `boolean` | no |  |

#### Response 200 (`Page_for_Plugin`)

| Field | Type | Required | Description |
|---|---|---|---|
| `findings` | `Finding[]` | no | Findings about the collection as a whole, such as a provider that could not be read; per-item findings stay on each item. |
| `items` | `Plugin[]` | yes | Rows for this page (already limited to the effective page size). |
| `nextCursor` | `string or null` | no | Opaque cursor for the next page, or `None` if this is the last page. |
| `total` | `integer or null` | no | Total number of rows across all pages, when cheap to compute (in-memory lists). `None` when the source can't count without scanning. |

#### Errors

| Status | Description | Type |
|---|---|---|
| `4XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |
| `5XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |

### `plugins_create`

Create plugins; `dryRun` returns the plan.

| Method | Path | Operation | Needs |
|---|---|---|---|
| `POST` | `/v1/plugins` | `plugins_create` | — |

#### Parameters

| Name | In | Type | Required | Description |
|---|---|---|---|---|
| `dryRun` | query | `boolean` | no |  |

#### Request (`PluginInstall`)

| Field | Type | Required | Description |
|---|---|---|---|
| `from` | `string` | yes | `catalog`: the entry name. `manifest`: the manifest's path, or its TOML text. |
| `source` | `PluginSource` | yes | Where a plugin is installed from. One of: `catalog`, `manifest`. |

#### Response 200 (`Mutation_for_Plugin`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `Plugin` | no | A plugin: its catalog entry joined with what is installed and loaded on this system. |

#### Errors

| Status | Description | Type |
|---|---|---|
| `4XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |
| `5XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |

### `plugins_bulk_patch`

Plan a PATCH of every plugins a filter matches, then apply the plan by `planId`.

| Method | Path | Operation | Needs |
|---|---|---|---|
| `PATCH` | `/v1/plugins` | `plugins_bulk_patch` | — |

#### Parameters

| Name | In | Type | Required | Description |
|---|---|---|---|---|
| `dryRun` | query | `boolean` | no |  |

#### Request (`BulkPatchArgs_for_PluginFilter_and_PluginChanges_changes`)

| Field | Type | Required | Description |
|---|---|---|---|
| `changes` | `PluginChanges or null` | no | The fields to set on every matched row; needed to plan. |
| `filter` | `BulkFilter_for_PluginFilter` | no | Which rows a bulk PATCH matches: the resource's typed filter, or every row with `all`. |
| `maxConcurrent` | `integer or null` | no | The most rows patched at once; 8 when omitted, and never more than 8. |
| `planId` | `string or null` | no | Apply this plan; the filter and changes are taken from it. |

#### Response 200 (`Mutation_for_BulkResult_for_Plugin`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `BulkResult_for_Plugin` | no | The result of applying a bulk PATCH plan: every frozen row, in the order it ran. |

#### Errors

| Status | Description | Type |
|---|---|---|
| `4XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |
| `5XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |

### `plugins_get`

Read plugins.

| Method | Path | Operation | Needs |
|---|---|---|---|
| `GET` | `/v1/plugins/{id}` | `plugins_get` | — |

#### Parameters

| Name | In | Type | Required | Description |
|---|---|---|---|---|
| `id` | path | `string` | yes |  |
| `id` | query | `string (uuid)` | yes |  |

#### Response 200 (`Plugin`)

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

#### Errors

| Status | Description | Type |
|---|---|---|
| `4XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |
| `5XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |

### `plugins_patch`

Set fields of plugins; `dryRun` returns the plan.

| Method | Path | Operation | Needs |
|---|---|---|---|
| `PATCH` | `/v1/plugins/{id}` | `plugins_patch` | — |

#### Parameters

| Name | In | Type | Required | Description |
|---|---|---|---|---|
| `id` | path | `string` | yes |  |
| `dryRun` | query | `boolean` | no |  |

#### Request (`PatchArgs_for_PluginKey_and_PluginChanges_changes`)

| Field | Type | Required | Description |
|---|---|---|---|
| `enabled` | `boolean or null` | no | Offer or withhold the plugin's tools. |
| `pin` | `string or null` | no | Hold fleet updates at this version; an empty value releases the hold. |
| `version` | `string or null` | no | Update the plugin on this system to this version now. |

#### Response 200 (`Mutation_for_Plugin`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `Plugin` | no | A plugin: its catalog entry joined with what is installed and loaded on this system. |

#### Errors

| Status | Description | Type |
|---|---|---|
| `4XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |
| `5XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |

### `plugins_delete`

Delete plugins; `dryRun` returns the plan.

| Method | Path | Operation | Needs |
|---|---|---|---|
| `DELETE` | `/v1/plugins/{id}` | `plugins_delete` | — |

#### Parameters

| Name | In | Type | Required | Description |
|---|---|---|---|---|
| `id` | path | `string` | yes |  |
| `id` | query | `string (uuid)` | yes |  |
| `dryRun` | query | `boolean` | no |  |

#### Response 200 (`Mutation_for_Plugin`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `Plugin` | no | A plugin: its catalog entry joined with what is installed and loaded on this system. |

#### Errors

| Status | Description | Type |
|---|---|---|
| `4XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |
| `5XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |

### `plugins_data_list`

List the data of one of plugins by `id`, paged.

| Method | Path | Operation | Needs |
|---|---|---|---|
| `GET` | `/v1/plugins/{id}/data` | `plugins_data_list` | — |

#### Parameters

| Name | In | Type | Required | Description |
|---|---|---|---|---|
| `id` | path | `string` | yes |  |
| `id` | query | `string (uuid)` | yes |  |
| `cursor` | query | `string or null` | no | Cursor from the previous page's `nextCursor`; omit for the first page. |
| `limit` | query | `integer or null` | no | Rows per page, 1 to 200; 50 when omitted. |

#### Response 200 (`Page_for_PluginDatum`)

| Field | Type | Required | Description |
|---|---|---|---|
| `findings` | `Finding[]` | no | Findings about the collection as a whole, such as a provider that could not be read; per-item findings stay on each item. |
| `items` | `PluginDatum[]` | yes | Rows for this page (already limited to the effective page size). |
| `nextCursor` | `string or null` | no | Opaque cursor for the next page, or `None` if this is the last page. |
| `total` | `integer or null` | no | Total number of rows across all pages, when cheap to compute (in-memory lists). `None` when the source can't count without scanning. |

#### Errors

| Status | Description | Type |
|---|---|---|
| `4XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |
| `5XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |

### `plugins_data_create`

Record one of the data of plugins by `id`.

| Method | Path | Operation | Needs |
|---|---|---|---|
| `POST` | `/v1/plugins/{id}/data` | `plugins_data_create` | — |

#### Parameters

| Name | In | Type | Required | Description |
|---|---|---|---|---|
| `id` | path | `string` | yes |  |
| `dryRun` | query | `boolean` | no |  |

#### Request (`PostArgs_for_PluginKey_and_PluginDataWrite`)

| Field | Type | Required | Description |
|---|---|---|---|
| `id` | `string (uuid)` | yes |  |
| `key` | `string` | yes |  |
| `value` | `string or null` | no | The JSON to store; omit it to remove the entry. |

#### Response 200 (`Mutation_for_PluginDataWrite`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `PluginDataWrite` | no | Set or remove one value a plugin stores. |

#### Errors

| Status | Description | Type |
|---|---|---|
| `4XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |
| `5XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |

### `plugins_updates_create`

Record one of the updates of plugins by `id`.

| Method | Path | Operation | Needs |
|---|---|---|---|
| `POST` | `/v1/plugins/{id}/updates` | `plugins_updates_create` | — |

#### Parameters

| Name | In | Type | Required | Description |
|---|---|---|---|---|
| `id` | path | `string` | yes |  |
| `dryRun` | query | `boolean` | no |  |

#### Request (`PostArgs_for_PluginKey_and_PluginUpdateArgs`)

| Field | Type | Required | Description |
|---|---|---|---|
| `allSystems` | `boolean or null` | no | Update plugins on every system; each resolves its own versions. |
| `expectedDigests` | `AssetDigest[]` | no | The sha256 digests `version` was verified with on the rollout controller. When set, the downloaded plugin must match one of them. |
| `id` | `string (uuid)` | yes |  |
| `prereleases` | `Prereleases` | no | Include pre-release (`-rc`) tags when resolving the newest version. Off by default (stable only). One of: `exclude`, `include`. |
| `system` | `string or null` | no | System to update the plugin on. Omit for this system. |
| `unsigned` | `Unsigned` | no | Accept a release published without a `.minisig` signature. Development builds only. One of: `refuse`, `allow`. |
| `version` | `string or null` | no | Explicit version/tag to move to (e.g. `0.1.1-rc.2`). Omit for the newest release on the resolved channel (same semantics as an install). |

#### Response 200 (`Mutation_for_PluginUpdateOutput`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `PluginUpdateOutput` | no |  |

#### Errors

| Status | Description | Type |
|---|---|---|
| `4XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |
| `5XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |

## Types

### `AssetDigest`

The sha256 a release asset was verified with before it was rolled out. A pinned apply refuses any downloaded bytes that match none of the pinned digests.

| Field | Type | Required | Description |
|---|---|---|---|
| `asset` | `string` | yes |  |
| `sha256` | `string` | yes |  |

### `BulkFilter_for_PluginFilter`

Which rows a bulk PATCH matches: the resource's typed filter, or every row with `all`.

| Field | Type | Required | Description |
|---|---|---|---|
| `all` | `boolean` | no | Match every row; required when no filter field is set. |
| `enabled` | `boolean or null` | no |  |
| `name` | `string or null` | no |  |
| `sideloaded` | `boolean or null` | no |  |
| `status` | `PluginLoadStatus or null` | no | One of: `loaded`, `notInstalled`, `installedNotLoaded`, `manifest`. |

### `BulkResult_for_Plugin`

The result of applying a bulk PATCH plan: every frozen row, in the order it ran.

| Field | Type | Required | Description |
|---|---|---|---|
| `items` | `BulkItem_for_Plugin[]` | yes |  |

### `ExecutionPlan`

What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes.

| Field | Type | Required | Description |
|---|---|---|---|
| `changes` | `PlannedChange[]` | no | The changes this verb would make. **Empty means "this verb has not implemented plan detail yet"**, NOT "nothing would change" — those are very different claims and a UI must not present the first as the second. `detailed` disambiguates them. |
| `confirmation` | `Confirmation` | no | What the operator must do before `activities.patch` runs the plan. |
| `detailed` | `boolean` | yes | Whether `changes` is a real enumeration. False = the generic gate response; the verb refused nothing, it simply cannot yet describe itself. |
| `dryRun` | `boolean` | yes | Always `true`. Nothing was changed. |
| `expiresAtMs` | `integer or null` | no | Unix milliseconds after which `activities.patch` answers `plan_expired`. |
| `howToExecute` | `string` | yes | How to actually apply it. |
| `inputs` | `JsonAny` | yes | The arguments as received, echoed so an operator can confirm the inputs before opting in, with every secret-shaped field redacted (the key is kept, the value replaced — see [`ExecutionPlan::generic`]). Free-form by nature — it is whatever this verb's Args are — which is what `JsonAny` is for. |
| `planId` | `string or null` | no | Pass to `activities.patch` to run exactly this plan. Absent when the plan was not recorded, e.g. on a nested call. |
| `reaches` | `string[]` | no | The api-surface ops applying the plan may call. |
| `refusals` | `PlanRefusal[]` | no |  |
| `replay` | `JsonAny or null` | no | The exact args `activities.patch` replays, for a verb that pins what it planned instead of deciding again. Absent means the call's own args. |
| `risk` | `Risk` | no | Ordered `Low < Medium < High`. Only `High` is ever declared explicitly; derivation never produces it. One of: `low`, `medium`, `high`. |
| `summary` | `string` | yes | One-line human summary of the intent. |
| `tool` | `string` | yes | Canonical `<domain>.<verb>` name of the tool that was planned. |

### `Finding`

Something about a resource that needs attention, with its cause and the actions that resolve it.

| Field | Type | Required | Description |
|---|---|---|---|
| `cause` | `string` | yes |  |
| `dismissed` | `boolean` | no | Dismissed by an operator; dismissing is a PATCH on the resource. |
| `id` | `string` | yes |  |
| `remediation` | `Remediation[]` | no |  |

### `PluginChanges`

The plugin fields to set; every omitted field is left as it is.

| Field | Type | Required | Description |
|---|---|---|---|
| `enabled` | `boolean or null` | no | Offer or withhold the plugin's tools. |
| `pin` | `string or null` | no | Hold fleet updates at this version; an empty value releases the hold. |
| `version` | `string or null` | no | Update the plugin on this system to this version now. |

### `PluginDataWrite`

Set or remove one value a plugin stores.

| Field | Type | Required | Description |
|---|---|---|---|
| `key` | `string` | yes |  |
| `value` | `string or null` | no | The JSON to store; omit it to remove the entry. |

### `PluginDatum`

One value a plugin stored.

| Field | Type | Required | Description |
|---|---|---|---|
| `key` | `string` | yes |  |
| `updatedAt` | `Timestamp` | yes | UTC instant as an RFC 3339 string. |
| `value` | `string` | yes | The stored JSON, as text. |

### `PluginLoadError`

The last load failure of an installed plugin on this system.

| Field | Type | Required | Description |
|---|---|---|---|
| `message` | `string` | yes | The loader's error, scrubbed of secrets. |
| `reason` | `PluginLoadFailure` | yes | Why an installed plugin did not load. One of: `backendNameRefused`, `protocolMismatch`, `idMismatch`, `schemaInvalid`, `crashedOnStart`, `spawnFailed`. |

### `PluginUpdateOutput`

| Field | Type | Required | Description |
|---|---|---|---|
| `errors` | `string[]` | no | Systems whose plugins could not be listed, with the reason. |
| `executed` | `boolean` | yes | False for a dry run; true when the install actually ran. |
| `installedVersion` | `string or null` | no | Currently-installed semver, or `None` when not installed on this host. |
| `loadError` | `PluginLoadError or null` | no | Set when the plugin is installed on this host but failed to load: `installedVersion` is then absent because nothing is running, not because nothing is installed. |
| `name` | `string` | yes | The plugin's `target_software`. |
| `note` | `string` | yes | Human-readable summary of what happened / would happen. |
| `rows` | `FleetPluginResult[]` | no | One row per (system, plugin) when `system` or `allSystems` was given. |
| `targetVersion` | `string` | yes | The version an update would move to (newest, or the pinned tag). Empty when the plugin has no catalog release source. |
| `updateAvailable` | `boolean` | yes | True when `target_version` is strictly newer than `installed_version` (or the plugin is not yet installed). Uses the same semver comparator as the daemon self-update. |

### `Remedy`

A state that needs attention, with what orca knows about why and the ways out, best first.

| Field | Type | Required | Description |
|---|---|---|---|
| `actions` | `Remediation[]` | yes | The fixes, best first. An `automatic` one runs `tool` with `args`: call it with `dryRun: true` for a plan, then `activities.patch`. |
| `cause` | `string or null` | no |  |
| `id` | `string` | yes | Stable code for the state, e.g. `system.asleep`. |
| `title` | `string` | yes |  |

## Example

```sh
curl -H "Authorization: Bearer $ORCA_TOKEN" "$ORCA_URL/v1/plugins"
```
