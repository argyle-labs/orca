# titles

## `titles_bulk_patch`

Plan a PATCH of every titles a filter matches, then apply the plan by `planId`.

REST: `PATCH /v1/titles` (`titles_bulk_patch`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `changes` | `TitleChanges or null` | no | The fields to set on every matched row; needed to plan. |
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `filter` | `BulkFilter_for_TitleFilter` | no | Which rows a bulk PATCH matches: the resource's typed filter, or every row with `all`. |
| `maxConcurrent` | `integer or null` | no | The most rows patched at once; 8 when omitted, and never more than 8. |
| `planId` | `string or null` | no | Apply this plan; the filter and changes are taken from it. |

### Output (`Mutation_for_BulkResult_for_TitleItem`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `BulkResult_for_TitleItem` | no | The result of applying a bulk PATCH plan: every frozen row, in the order it ran. |

## `titles_create`

Create titles; `dryRun` returns the plan.

REST: `POST /v1/titles` (`titles_create`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `externalIds` | `ExternalId[]` | no | Repeatable: `--external-id <source>:<id>`, e.g. `tvdb:121361`. |
| `mediaType` | `MediaType` | yes | The media *type* axis — carried on `BackendDef::kind`. This is the primary axis the aggregation surface groups by (`media.detail --media-type audiobooks`). One of: `movies`, `tv`, `music`, `podcasts`, `audiobooks`, `ebooks`, `comics`. |
| `mesh` | `string or null` | no | The row's home mesh; this mesh when absent. |
| `prefer` | `string[]` | no | Preferred quality or format, best first. |
| `reject` | `string[]` | no | A quality or format never to grab. |
| `searchNow` | `boolean` | no | Search now instead of only monitoring. |
| `title` | `string or null` | no |  |

### Output (`Mutation_for_TitleItem`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `TitleItem` | no | A title: one work across every media backend, with what each holds, serves and wants of it. |

## `titles_delete`

Delete titles; `dryRun` returns the plan.

REST: `DELETE /v1/titles/{id}` (`titles_delete`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `id` | `string (uuid)` | yes |  |
| `mesh` | `string or null` | no | The row's home mesh; this mesh when absent. |

### Output (`Mutation_for_TitleItem`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `TitleItem` | no | A title: one work across every media backend, with what each holds, serves and wants of it. |

## `titles_get`

Read titles.

REST: `GET /v1/titles/{id}` (`titles_get`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `id` | `string (uuid)` | yes |  |

### Output (`TitleItem`)

| Field | Type | Required | Description |
|---|---|---|---|
| `collections` | `string[]` | yes | The collections, series and reading lists that hold this title. |
| `downloadedBy` | `string[]` | yes | Acquirers that got this title. |
| `externalIds` | `ExternalId[]` | yes | Canonical external ids, the keys titles merge on. |
| `health` | `Health` | yes | The health carried by every resource: its state and its findings. |
| `id` | `string (uuid)` | yes |  |
| `mediaType` | `MediaType` | yes | The media *type* axis — carried on `BackendDef::kind`. This is the primary axis the aggregation surface groups by (`media.detail --media-type audiobooks`). One of: `movies`, `tv`, `music`, `podcasts`, `audiobooks`, `ebooks`, `comics`. |
| `series` | `SeriesRef or null` | no |  |
| `servedBy` | `string[]` | yes | Servers that hold this title. |
| `sources` | `Source[]` | yes |  |
| `title` | `string` | yes |  |
| `variants` | `Variant[]` | yes |  |
| `wanted` | `RequestState or null` | no | Where the request stands across acquirers; absent when no acquirer wants it. |
| `year` | `integer or null` | no |  |

## `titles_list`

List titles: paged, searchable, filterable and sortable.

REST: `GET /v1/titles` (`titles_list`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `cursor` | `string or null` | no | Cursor from the previous page's `nextCursor`; omit for the first page. |
| `filter` | `TitleFilter` | no | The resource's typed filter. |
| `limit` | `integer or null` | no | Rows per page, 1 to 200; 50 when omitted. |
| `mesh` | `string or null` | no | Only rows whose home is this mesh. |
| `q` | `string or null` | no | Server-side search text. |
| `sort` | `Sort_for_TitleSortKey or null` | no |  |

### Output (`Page_for_Tagged_for_TitleItem`)

| Field | Type | Required | Description |
|---|---|---|---|
| `findings` | `Finding[]` | no | Findings about the collection as a whole, such as a provider that could not be read; per-item findings stay on each item. |
| `items` | `Tagged_for_TitleItem[]` | yes | Rows for this page (already limited to the effective page size). |
| `nextCursor` | `string or null` | no | Opaque cursor for the next page, or `None` if this is the last page. |
| `total` | `integer or null` | no | Total number of rows across all pages, when cheap to compute (in-memory lists). `None` when the source can't count without scanning. |

## `titles_patch`

Set fields of titles; `dryRun` returns the plan.

REST: `PATCH /v1/titles/{id}` (`titles_patch`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `blocklist` | `string or null` | no | The acquirer-local id of a bad release never to grab again; a search follows. |
| `collections` | `array or null` | no | The collections that hold the title, by name; it joins the end of each new one and leaves the rest. A name no server holds is created. |
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `id` | `string (uuid)` | yes |  |
| `import` | `string or null` | no | Import the title's completed downloads. A token already run changes nothing. |
| `mesh` | `string or null` | no | The row's home mesh; this mesh when absent. |
| `metadata` | `MetadataField[]` | no | Metadata to set, e.g. `--field series_index=2`; each server maps the keys onto its own fields. |
| `prefer` | `string[]` | no | With `wanted: true`: preferred quality or format. |
| `reject` | `string[]` | no | With `wanted: true`: a quality or format never to grab. |
| `rescan` | `string or null` | no | Tell every server to re-read the title. A token already run changes nothing. |
| `search` | `string or null` | no | Search every acquirer for the title now. A token already run changes nothing. |
| `wanted` | `boolean or null` | no | `true` asks every acquirer to want the title, `false` stops wanting it; held copies are kept. |

### Output (`Mutation_for_TitleItem`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `TitleItem` | no | A title: one work across every media backend, with what each holds, serves and wants of it. |
