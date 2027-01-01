# releases

## `releases_bulk_patch`

Plan a PATCH of every releases a filter matches, then apply the plan by `planId`.

REST: `PATCH /v1/releases` (`releases_bulk_patch`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `changes` | `ReleaseChanges or null` | no | The fields to set on every matched row; needed to plan. |
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `filter` | `BulkFilter_for_ReleaseFilter` | no | Which rows a bulk PATCH matches: the resource's typed filter, or every row with `all`. |
| `maxConcurrent` | `integer or null` | no | The most rows patched at once; 8 when omitted, and never more than 8. |
| `planId` | `string or null` | no | Apply this plan; the filter and changes are taken from it. |

### Output (`Mutation_for_BulkResult_for_PluginRelease`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `BulkResult_for_PluginRelease` | no | The result of applying a bulk PATCH plan: every frozen row, in the order it ran. |

## `releases_get`

Read releases.

REST: `GET /v1/releases/{id}` (`releases_get`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `host` | `string or null` | no |  |
| `repoUrl` | `string` | yes |  |
| `tag` | `string` | yes |  |

### Output (`PluginRelease`)

| Field | Type | Required | Description |
|---|---|---|---|
| `assets` | `integer (uint32)` | yes |  |
| `host` | `string` | yes |  |
| `id` | `string` | yes |  |
| `repoUrl` | `string` | yes |  |
| `stage` | `Stage` | yes | Where a release stands on its forge. One of: `draft`, `prerelease`, `stable`. |
| `tag` | `string` | yes |  |

## `releases_list`

List releases: paged, searchable, filterable and sortable.

REST: `GET /v1/releases` (`releases_list`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `cursor` | `string or null` | no | Cursor from the previous page's `nextCursor`; omit for the first page. |
| `filter` | `ReleaseFilter` | no | The resource's typed filter. |
| `limit` | `integer or null` | no | Rows per page, 1 to 200; 50 when omitted. |
| `q` | `string or null` | no | Server-side search text. |
| `sort` | `Sort_for_ReleaseSortKey or null` | no |  |

### Output (`Page_for_PluginRelease`)

| Field | Type | Required | Description |
|---|---|---|---|
| `findings` | `Finding[]` | no | Findings about the collection as a whole, such as a provider that could not be read; per-item findings stay on each item. |
| `items` | `PluginRelease[]` | yes | Rows for this page (already limited to the effective page size). |
| `nextCursor` | `string or null` | no | Opaque cursor for the next page, or `None` if this is the last page. |
| `total` | `integer or null` | no | Total number of rows across all pages, when cheap to compute (in-memory lists). `None` when the source can't count without scanning. |

## `releases_patch`

Set fields of releases; `dryRun` returns the plan.

REST: `PATCH /v1/releases/{id}` (`releases_patch`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `approvalId` | `string or null` | no | The granted approval for this host, repository and tag; `stable` is refused without one. |
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `host` | `string or null` | no |  |
| `repoUrl` | `string` | yes |  |
| `state` | `Promotion or null` | no | One of: `prerelease`, `stable`. |
| `tag` | `string` | yes |  |

### Output (`Mutation_for_PluginRelease`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `PluginRelease` | no | One release of a repository on a registered release host. |
