# titles

A row tagged with the mesh it lives in.

## Operations

### `titles_list`

List titles: paged, searchable, filterable and sortable.

| Method | Path | Operation | Needs |
|---|---|---|---|
| `GET` | `/v1/titles` | `titles_list` | — |

#### Parameters

| Name | In | Type | Required | Description |
|---|---|---|---|---|
| `cursor` | query | `string or null` | no | Cursor from the previous page's `nextCursor`; omit for the first page. |
| `limit` | query | `integer or null` | no | Rows per page, 1 to 200; 50 when omitted. |
| `q` | query | `string or null` | no | Server-side search text. |
| `filter` | query | `object` | no | Which titles a list returns. |
| `sort` | query | `Sort_for_TitleSortKey or null` | no |  |
| `mesh` | query | `string or null` | no | Only rows whose home is this mesh. |
| `watch` | query | `boolean` | no |  |

#### Response 200 (`Page_for_Tagged_for_TitleItem`)

| Field | Type | Required | Description |
|---|---|---|---|
| `findings` | `Finding[]` | no | Findings about the collection as a whole, such as a provider that could not be read; per-item findings stay on each item. |
| `items` | `Tagged_for_TitleItem[]` | yes | Rows for this page (already limited to the effective page size). |
| `nextCursor` | `string or null` | no | Opaque cursor for the next page, or `None` if this is the last page. |
| `total` | `integer or null` | no | Total number of rows across all pages, when cheap to compute (in-memory lists). `None` when the source can't count without scanning. |

#### Errors

| Status | Description | Type |
|---|---|---|
| `101` | With `watch=true`, a WebSocket; each text message is one of these frames. Close code 4401 means the session is no longer valid: sign in again. | `Change_for_TitleItem` |
| `4XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |
| `5XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |

### `titles_create`

Create titles; `dryRun` returns the plan.

| Method | Path | Operation | Needs |
|---|---|---|---|
| `POST` | `/v1/titles` | `titles_create` | — |

#### Parameters

| Name | In | Type | Required | Description |
|---|---|---|---|---|
| `dryRun` | query | `boolean` | no |  |

#### Request (`Homed_for_TitleDraft`)

| Field | Type | Required | Description |
|---|---|---|---|
| `externalIds` | `ExternalId[]` | no | Repeatable: `--external-id <source>:<id>`, e.g. `tvdb:121361`. |
| `mediaType` | `MediaType` | yes | The media *type* axis — carried on `BackendDef::kind`. This is the primary axis the aggregation surface groups by (`media.detail --media-type audiobooks`). One of: `movies`, `tv`, `music`, `podcasts`, `audiobooks`, `ebooks`, `comics`. |
| `mesh` | `string or null` | no | The row's home mesh; this mesh when absent. |
| `prefer` | `string[]` | no | Preferred quality or format, best first. |
| `reject` | `string[]` | no | A quality or format never to grab. |
| `searchNow` | `boolean` | no | Search now instead of only monitoring. |
| `title` | `string or null` | no |  |

#### Response 200 (`Mutation_for_TitleItem`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `TitleItem` | no | A title: one work across every media backend, with what each holds, serves and wants of it. |

#### Errors

| Status | Description | Type |
|---|---|---|
| `4XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |
| `5XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |

### `titles_bulk_patch`

Plan a PATCH of every titles a filter matches, then apply the plan by `planId`.

| Method | Path | Operation | Needs |
|---|---|---|---|
| `PATCH` | `/v1/titles` | `titles_bulk_patch` | — |

#### Parameters

| Name | In | Type | Required | Description |
|---|---|---|---|---|
| `dryRun` | query | `boolean` | no |  |

#### Request (`BulkPatchArgs_for_TitleFilter_and_TitleChanges_changes`)

| Field | Type | Required | Description |
|---|---|---|---|
| `changes` | `TitleChanges or null` | no | The fields to set on every matched row; needed to plan. |
| `filter` | `BulkFilter_for_TitleFilter` | no | Which rows a bulk PATCH matches: the resource's typed filter, or every row with `all`. |
| `maxConcurrent` | `integer or null` | no | The most rows patched at once; 8 when omitted, and never more than 8. |
| `planId` | `string or null` | no | Apply this plan; the filter and changes are taken from it. |

#### Response 200 (`Mutation_for_BulkResult_for_TitleItem`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `BulkResult_for_TitleItem` | no | The result of applying a bulk PATCH plan: every frozen row, in the order it ran. |

#### Errors

| Status | Description | Type |
|---|---|---|
| `4XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |
| `5XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |

### `titles_get`

Read titles.

| Method | Path | Operation | Needs |
|---|---|---|---|
| `GET` | `/v1/titles/{id}` | `titles_get` | — |

#### Parameters

| Name | In | Type | Required | Description |
|---|---|---|---|---|
| `id` | path | `string` | yes |  |
| `watch` | query | `boolean` | no |  |

#### Response 200 (`TitleItem`)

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

#### Errors

| Status | Description | Type |
|---|---|---|
| `101` | With `watch=true`, a WebSocket; each text message is one of these frames. Close code 4401 means the session is no longer valid: sign in again. | `Change_for_TitleItem` |
| `4XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |
| `5XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |

### `titles_patch`

Set fields of titles; `dryRun` returns the plan.

| Method | Path | Operation | Needs |
|---|---|---|---|
| `PATCH` | `/v1/titles/{id}` | `titles_patch` | — |

#### Parameters

| Name | In | Type | Required | Description |
|---|---|---|---|---|
| `id` | path | `string` | yes |  |
| `dryRun` | query | `boolean` | no |  |

#### Request (`Homed_for_PatchArgs_for_TitleKey_and_TitleChanges_changes`)

| Field | Type | Required | Description |
|---|---|---|---|
| `blocklist` | `string or null` | no | The acquirer-local id of a bad release never to grab again; a search follows. |
| `collections` | `array or null` | no | The collections that hold the title, by name; it joins the end of each new one and leaves the rest. A name no server holds is created. |
| `import` | `string or null` | no | Import the title's completed downloads. A token already run changes nothing. |
| `mesh` | `string or null` | no | The row's home mesh; this mesh when absent. |
| `metadata` | `MetadataField[]` | no | Metadata to set, e.g. `--field series_index=2`; each server maps the keys onto its own fields. |
| `prefer` | `string[]` | no | With `wanted: true`: preferred quality or format. |
| `reject` | `string[]` | no | With `wanted: true`: a quality or format never to grab. |
| `rescan` | `string or null` | no | Tell every server to re-read the title. A token already run changes nothing. |
| `search` | `string or null` | no | Search every acquirer for the title now. A token already run changes nothing. |
| `wanted` | `boolean or null` | no | `true` asks every acquirer to want the title, `false` stops wanting it; held copies are kept. |

#### Response 200 (`Mutation_for_TitleItem`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `TitleItem` | no | A title: one work across every media backend, with what each holds, serves and wants of it. |

#### Errors

| Status | Description | Type |
|---|---|---|
| `4XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |
| `5XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |

### `titles_delete`

Delete titles; `dryRun` returns the plan.

| Method | Path | Operation | Needs |
|---|---|---|---|
| `DELETE` | `/v1/titles/{id}` | `titles_delete` | — |

#### Parameters

| Name | In | Type | Required | Description |
|---|---|---|---|---|
| `id` | path | `string` | yes |  |
| `mesh` | query | `string or null` | no | The row's home mesh; this mesh when absent. |
| `dryRun` | query | `boolean` | no |  |

#### Response 200 (`Mutation_for_TitleItem`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `TitleItem` | no | A title: one work across every media backend, with what each holds, serves and wants of it. |

#### Errors

| Status | Description | Type |
|---|---|---|
| `4XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |
| `5XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |

## Types

### `BulkFilter_for_TitleFilter`

Which rows a bulk PATCH matches: the resource's typed filter, or every row with `all`.

| Field | Type | Required | Description |
|---|---|---|---|
| `all` | `boolean` | no | Match every row; required when no filter field is set. |
| `health` | `HealthState or null` | no | One of: `ok`, `degraded`, `down`, `unknown`. |
| `mediaType` | `MediaType or null` | no | One of: `movies`, `tv`, `music`, `podcasts`, `audiobooks`, `ebooks`, `comics`. |
| `wanted` | `RequestState or null` | no |  |

### `BulkResult_for_TitleItem`

The result of applying a bulk PATCH plan: every frozen row, in the order it ran.

| Field | Type | Required | Description |
|---|---|---|---|
| `items` | `BulkItem_for_TitleItem[]` | yes |  |

### `ExecutionPlan`

What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes.

| Field | Type | Required | Description |
|---|---|---|---|
| `changes` | `PlannedChange[]` | no | The changes this verb would make. **Empty means "this verb has not implemented plan detail yet"**, NOT "nothing would change" — those are very different claims and a UI must not present the first as the second. `detailed` disambiguates them. |
| `confirmation` | `Confirmation` | no | What the operator must do before `activities.patch` runs the plan. |
| `detailed` | `boolean` | yes | Whether `changes` is a real enumeration. False = the generic gate response; the verb refused nothing, it simply cannot yet describe itself. |
| `dryRun` | `boolean` | yes | Always `true`. Nothing was changed. |
| `expiresAt` | `Timestamp or null` | no | When `activities.patch` starts answering `plan_expired`. |
| `howToExecute` | `string` | yes | How to actually apply it. |
| `inputs` | `JsonAny` | yes | The arguments as received, echoed so an operator can confirm the inputs before opting in, with every secret-shaped field redacted (the key is kept, the value replaced — see [`ExecutionPlan::generic`]). Free-form by nature — it is whatever this verb's Args are — which is what `JsonAny` is for. |
| `planId` | `string or null` | no | Pass to `activities.patch` to run exactly this plan. Absent when the plan was not recorded, e.g. on a nested call. |
| `reaches` | `string[]` | no | The api-surface ops applying the plan may call. |
| `refusals` | `PlanRefusal[]` | no |  |
| `replay` | `JsonAny or null` | no | The exact args `activities.patch` replays, for a verb that pins what it planned instead of deciding again. Absent means the call's own args. |
| `revision` | `string or null` | no | Fingerprint of the target's settable fields when it was planned; applying the plan refuses if they changed since. |
| `risk` | `Risk` | no | Ordered `Low < Medium < High`. Only `High` is ever declared explicitly; derivation never produces it. One of: `low`, `medium`, `high`. |
| `summary` | `string` | yes | One-line human summary of the intent. |
| `tool` | `string` | yes | Canonical `<domain>.<verb>` name of the tool that was planned. |

### `ExternalId`

One external identifier that canonicalizes the work. The MERGE KEY: two variants sharing any `(source, id)` are the same unit.

| Field | Type | Required | Description |
|---|---|---|---|
| `id` | `string` | yes |  |
| `source` | `string` | yes | Id namespace (`tmdb` / `imdb` / `tvdb` / `musicbrainz` / `isbn` / `comicvine` / `audible_asin` / …). |

### `Finding`

One diagnosed condition, deduplicated by `(source, kind, subject)`. Stored as an alert that resolves in place once the condition clears.

| Field | Type | Required | Description |
|---|---|---|---|
| `cause` | `string` | yes |  |
| `detail` | `string` | no |  |
| `kind` | `FindingKind` | yes | What is wrong; one of the kinds its source declared. |
| `remediation` | `Remediation[]` | no | The ways out. An automatic one is applied by planning its tool and applying the plan with `activities.patch`. |
| `severity` | `DiagnosticSeverity` | yes | How serious a [`Finding`] is. Ordered least→most severe. One of: `ok`, `info`, `warn`, `crit`. |
| `source` | `string` | no |  |
| `subject` | `string` | yes |  |

### `Health`

The health carried by every resource: its state and its findings.

| Field | Type | Required | Description |
|---|---|---|---|
| `findings` | `Finding[]` | no |  |
| `state` | `HealthState` | yes | Overall health of a resource. One of: `ok`, `degraded`, `down`, `unknown`. |

### `MetadataField`

One metadata field to set.

| Field | Type | Required | Description |
|---|---|---|---|
| `key` | `string` | yes |  |
| `value` | `string` | yes |  |

### `SeriesRef`

A series/sequence position, tying a unit to the cross-format reading-order convergence (e.g. Stormlight #1). Kept generic across media types.

| Field | Type | Required | Description |
|---|---|---|---|
| `name` | `string` | yes |  |
| `sequence` | `string or null` | no |  |

### `Source`

One way a unit is served: by which server/share, over which method, at what URL.

| Field | Type | Required | Description |
|---|---|---|---|
| `by` | `string` | yes | The server app name (`plex`) or storage backend name (`smb`) doing the source. |
| `method` | `SourceKind` | yes | How a unit is served. One of: `app_stream`, `file_share`. |
| `url` | `string or null` | no | Stream URL or share URL (`smb://host/share/path`, `nfs://host:/export/path`). |

### `Tagged_for_TitleItem`

A row tagged with the mesh it lives in.

| Field | Type | Required | Description |
|---|---|---|---|
| `collections` | `string[]` | yes | The collections, series and reading lists that hold this title. |
| `downloadedBy` | `string[]` | yes | Acquirers that got this title. |
| `externalIds` | `ExternalId[]` | yes | Canonical external ids, the keys titles merge on. |
| `health` | `Health` | yes | The health carried by every resource: its state and its findings. |
| `id` | `string (uuid)` | yes |  |
| `mediaType` | `MediaType` | yes | The media *type* axis — carried on `BackendDef::kind`. This is the primary axis the aggregation surface groups by (`media.detail --media-type audiobooks`). One of: `movies`, `tv`, `music`, `podcasts`, `audiobooks`, `ebooks`, `comics`. |
| `mesh` | `string` | yes | The row's home mesh; writes go there. |
| `series` | `SeriesRef or null` | no |  |
| `servedBy` | `string[]` | yes | Servers that hold this title. |
| `sources` | `Source[]` | yes |  |
| `title` | `string` | yes |  |
| `variants` | `Variant[]` | yes |  |
| `wanted` | `RequestState or null` | no | Where the request stands across acquirers; absent when no acquirer wants it. |
| `year` | `integer or null` | no |  |

### `TitleChanges`

The title changes to make; every omitted field is left as it is.

| Field | Type | Required | Description |
|---|---|---|---|
| `blocklist` | `string or null` | no | The acquirer-local id of a bad release never to grab again; a search follows. |
| `collections` | `array or null` | no | The collections that hold the title, by name; it joins the end of each new one and leaves the rest. A name no server holds is created. |
| `import` | `string or null` | no | Import the title's completed downloads. A token already run changes nothing. |
| `metadata` | `MetadataField[]` | no | Metadata to set, e.g. `--field series_index=2`; each server maps the keys onto its own fields. |
| `prefer` | `string[]` | no | With `wanted: true`: preferred quality or format. |
| `reject` | `string[]` | no | With `wanted: true`: a quality or format never to grab. |
| `rescan` | `string or null` | no | Tell every server to re-read the title. A token already run changes nothing. |
| `search` | `string or null` | no | Search every acquirer for the title now. A token already run changes nothing. |
| `wanted` | `boolean or null` | no | `true` asks every acquirer to want the title, `false` stops wanting it; held copies are kept. |

### `Variant`

One concrete manifestation of a unit: a quality/format variant plus its tracks and where it lives. A 4K copy and a 1080p copy are two variants of one unit.

| Field | Type | Required | Description |
|---|---|---|---|
| `container` | `string or null` | no | Container/format (`mkv` / `m4b` / `epub`). |
| `locations` | `Location[]` | no | Physical location(s) of this variant's bytes. |
| `quality` | `string or null` | no | Quality/edition marker (`2160p` / `1080p` / `FLAC` / `epub` / `cbz`). |
| `tracks` | `Track[]` | no | Tracks (video/audio/subtitle) — subtitles included here belong to this unit. |

## Example

```sh
curl -H "Authorization: Bearer $ORCA_TOKEN" "$ORCA_URL/v1/titles"
```
