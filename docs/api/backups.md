# backups

A backup job: one instance of one backup kind, the targets it is written to, and its last result.

## Operations

### `backups_list`

List backups: paged, searchable, filterable and sortable.

| Method | Path | Operation | Needs |
|---|---|---|---|
| `GET` | `/v1/backups` | `backups_list` | — |

#### Parameters

| Name | In | Type | Required | Description |
|---|---|---|---|---|
| `cursor` | query | `string or null` | no | Cursor from the previous page's `nextCursor`; omit for the first page. |
| `limit` | query | `integer or null` | no | Rows per page, 1 to 200; 50 when omitted. |
| `q` | query | `string or null` | no | Server-side search text. |
| `filter` | query | `object` | no | Which backup jobs a list returns. |
| `sort` | query | `Sort_for_BackupSortKey or null` | no |  |
| `watch` | query | `boolean` | no |  |

#### Response 200 (`Page_for_BackupJob`)

| Field | Type | Required | Description |
|---|---|---|---|
| `findings` | `Finding[]` | no | Findings about the collection as a whole, such as a provider that could not be read; per-item findings stay on each item. |
| `items` | `BackupJob[]` | yes | Rows for this page (already limited to the effective page size). |
| `nextCursor` | `string or null` | no | Opaque cursor for the next page, or `None` if this is the last page. |
| `total` | `integer or null` | no | Total number of rows across all pages, when cheap to compute (in-memory lists). `None` when the source can't count without scanning. |

#### Errors

| Status | Description | Type |
|---|---|---|
| `101` | With `watch=true`, a WebSocket; each text message is one of these frames. Close code 4401 means the session is no longer valid: sign in again. | `Change_for_BackupJob` |
| `4XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |
| `5XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |

### `backups_get`

Read backups.

| Method | Path | Operation | Needs |
|---|---|---|---|
| `GET` | `/v1/backups/{id}` | `backups_get` | — |

#### Parameters

| Name | In | Type | Required | Description |
|---|---|---|---|---|
| `id` | path | `string` | yes |  |
| `watch` | query | `boolean` | no |  |

#### Response 200 (`BackupJob`)

| Field | Type | Required | Description |
|---|---|---|---|
| `backups` | `integer (uint64)` | yes | How many backups the targets hold for this job. |
| `health` | `Health` | yes | The health carried by every resource: its state and its findings. |
| `id` | `string (uuid)` | yes |  |
| `instance` | `string` | yes |  |
| `kind` | `string` | yes |  |
| `last` | `BackupRecord or null` | no | The newest backup across every target. |
| `targets` | `string[]` | yes | The targets (`<kind>/<name>`) this job is written to. |
| `title` | `string` | yes |  |

#### Errors

| Status | Description | Type |
|---|---|---|
| `101` | With `watch=true`, a WebSocket; each text message is one of these frames. Close code 4401 means the session is no longer valid: sign in again. | `Change_for_BackupJob` |
| `4XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |
| `5XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |

### `backups_restore_create`

Record one of the restore of backups by `id`.

| Method | Path | Operation | Needs |
|---|---|---|---|
| `POST` | `/v1/backups/{id}/restore` | `backups_restore_create` | step-up |

#### Parameters

| Name | In | Type | Required | Description |
|---|---|---|---|---|
| `id` | path | `string` | yes |  |
| `dryRun` | query | `boolean` | no |  |

#### Request (`PostArgs_for_BackupKey_and_RestoreBody`)

| Field | Type | Required | Description |
|---|---|---|---|
| `backupId` | `string or null` | no | The backup id from `runs`; the newest when omitted. |
| `id` | `string (uuid)` | yes |  |

#### Response 200 (`Mutation_for_BackupRestoreOutput`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `BackupRestoreOutput` | no | The outcome of a restore call: either it ran, or it refused pending a selection and returned the choices. |

#### Errors

| Status | Description | Type |
|---|---|---|
| `4XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |
| `5XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |

### `backups_run_create`

Record one of the run of backups by `id`.

| Method | Path | Operation | Needs |
|---|---|---|---|
| `POST` | `/v1/backups/{id}/run` | `backups_run_create` | — |

#### Parameters

| Name | In | Type | Required | Description |
|---|---|---|---|---|
| `id` | path | `string` | yes |  |
| `dryRun` | query | `boolean` | no |  |

#### Request (`PostArgs_for_BackupKey_and_Singleton`)

| Field | Type | Required | Description |
|---|---|---|---|
| `id` | `string (uuid)` | yes |  |

#### Response 200 (`Mutation_for_BackupRunOutput`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `BackupRunOutput` | no |  |

#### Errors

| Status | Description | Type |
|---|---|---|
| `4XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |
| `5XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |

### `backups_runs_list`

List the runs of one of backups by `id`, paged.

| Method | Path | Operation | Needs |
|---|---|---|---|
| `GET` | `/v1/backups/{id}/runs` | `backups_runs_list` | — |

#### Parameters

| Name | In | Type | Required | Description |
|---|---|---|---|---|
| `id` | path | `string` | yes |  |
| `cursor` | query | `string or null` | no | Cursor from the previous page's `nextCursor`; omit for the first page. |
| `limit` | query | `integer or null` | no | Rows per page, 1 to 200; 50 when omitted. |

#### Response 200 (`Page_for_BackupRecord`)

| Field | Type | Required | Description |
|---|---|---|---|
| `findings` | `Finding[]` | no | Findings about the collection as a whole, such as a provider that could not be read; per-item findings stay on each item. |
| `items` | `BackupRecord[]` | yes | Rows for this page (already limited to the effective page size). |
| `nextCursor` | `string or null` | no | Opaque cursor for the next page, or `None` if this is the last page. |
| `total` | `integer or null` | no | Total number of rows across all pages, when cheap to compute (in-memory lists). `None` when the source can't count without scanning. |

#### Errors

| Status | Description | Type |
|---|---|---|
| `4XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |
| `5XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |

## Types

### `BackupRecord`

A finished backup you can restore from.

| Field | Type | Required | Description |
|---|---|---|---|
| `checksum` | `string or null` | no | Optional integrity checksum over the payload (provider-defined algorithm). |
| `createdMs` | `integer (int64)` | yes | When the backup completed, Unix milliseconds. |
| `fileCount` | `integer (uint64)` | no | Number of files captured in the payload. |
| `id` | `string` | yes | Stable, sortable id for this backup: the compact UTC stamp (`YYYYMMDD-HHMMSS`). Unique within a `(kind, instance)` and the value a restore selects with. Sorting ids lexically sorts them chronologically. |
| `instance` | `string` | yes | Instance within the kind. `default` when the kind is single-instance. |
| `kind` | `string` | yes | The backup KIND / provider that produced it (`host`, `service`, `nfs`, …). |
| `note` | `string or null` | no | Free-form provider note (e.g. which strategy/paths were captured). |
| `path` | `string` | no | Absolute path to this backup's payload directory on the host that holds it. Derived by the store from WHERE the manifest was found, never read back from the manifest: a manifest on a shared pool may be written by another host or crafted, and this path is what prune deletes. On disk it is the slot-relative `payload`. |
| `payloadDigest` | `string or null` | no | `sha256:<hex>` digest core computes over the payload tree at commit (sorted relative paths and each file's sha256). A test restore restores the payload into scratch and compares against it. Absent on backups committed before core recorded it. |
| `sizeBytes` | `integer (uint64)` | no | Total payload size in bytes. |
| `system` | `string` | no | The system holding this backup. Empty = this one. `path` is absolute "on the host that holds it", which is unusable without knowing which host that is. A fleet-wide listing that omitted this would show backups a restore could not be routed to — and the operator must never have to name a host to find out. |
| `writer` | `BackupWriter or null` | no | The host that wrote this backup. Absent on backups written before writer identity was recorded. |

### `BackupRestoreOutput`

The outcome of a restore call: either it ran, or it refused pending a selection and returned the choices.

| Field | Type | Required | Description |
|---|---|---|---|
| `available` | `BackupRecord[]` | no |  |
| `message` | `string` | no |  |
| `record` | `BackupRecord` | no | A finished backup you can restore from. |
| `status` | `"awaitingSelection"` | no |  |

### `BackupRunOutput`

| Field | Type | Required | Description |
|---|---|---|---|
| `errors` | `BackupError[]` | yes | Per-(target,kind,instance) failures — the run does not abort on one. |
| `produced` | `BackupRecord[]` | yes | Records produced this run (across every target fanned out to). |
| `systemErrors` | `string[]` | no | Systems that could not be asked to run. Distinct from `errors`: those are backups that were ATTEMPTED and failed, these were never started at all, and an operator must be able to tell those apart. |
| `targets` | `string[]` | yes | Targets this run wrote to (`<kind>/<name>`). |
| `unchanged` | `UnchangedBackup[]` | no | Backups the kind skipped because nothing changed since the latest one. |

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

## Example

```sh
curl -H "Authorization: Bearer $ORCA_TOKEN" "$ORCA_URL/v1/backups"
```
