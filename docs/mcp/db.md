# db

## `db.detail`

Read-only DB detail. `view=summary` shows the current schema version and pending-migration count; `view=stats` returns per-table storage cost (bytes + row count) from the SQLite `dbstat` virtual table — use it to find which table drives db file growth.

REST: `POST /api/v1/db.detail` (`dbDetail`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `peer` | `string` | no | Optional. Run this tool on a remote system over the mesh — universal peer-dispatch. Accepts the peer's machine_id (peer_id), hostname/display name, or LAN address (any of the three). Prefer the stable machine_id — the display name is mutable and can duplicate, in which case a name/addr selector is rejected as ambiguous and you must use the machine_id. Omit to run on the local host. |
| `view` | `DbDetailView` | no | Which facet to report. Defaults to `summary`. One of: `summary`, `stats`. |

### Output (`DbStatusReport or DbStatsReport`)

| Field | Type | Required | Description |
|---|---|---|---|
| `current` | `integer (int64)` | no | Highest applied migration version (YYYYMMDDHHMMSS timestamp, or 0 if only the apply_schema baseline has run). |
| `pending` | `integer (uint32)` | no | Pending migration count (total - applied). |
| `tables` | `TableStatRow[]` | no | Per-table storage cost, sorted largest-first. |
| `total` | `integer (uint32)` | no | Total migrations compiled into this orca binary. |
| `totalBytes` | `integer (int64)` | no | Total bytes across all user tables (sum of `tables[].bytes`). |

## `db.update`

Drive DB maintenance. `action`: - `migrate`: apply all pending migrations. - `up`: apply the next pending migration (one step). - `down`: revert the most recently applied migration (one step). - `sweep`: delete rows older than `days` from `table` (FTS5 mirrors cascade; run `compact` afterwards to reclaim disk). - `compact`: reclaim disk space — full `VACUUM` (default) or `incremental`.

REST: `POST /api/v1/db.update` (`dbUpdate`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `action` | `DbUpdateAction` | yes | Which maintenance action to run. One of: `migrate`, `up`, `down`, `sweep`, `compact`. |
| `compaction` | `Compaction` | no | `compact`: a full VACUUM, or an incremental one that reclaims a fixed batch of pages. One of: `full`, `incremental`. |
| `days` | `integer (uint32)` | no | `sweep`: delete rows older than this many days. Default 14. |
| `dryRun` | `boolean` | no | Describe the change without applying it: returns an ExecutionPlan and changes nothing. Omitted or false applies the change. |
| `peer` | `string` | no | Optional. Run this tool on a remote system over the mesh — universal peer-dispatch. Accepts the peer's machine_id (peer_id), hostname/display name, or LAN address (any of the three). Prefer the stable machine_id — the display name is mutable and can duplicate, in which case a name/addr selector is rejected as ambiguous and you must use the machine_id. Omit to run on the local host. |
| `table` | `string or null` | no | `sweep`: table to sweep (currently only `session_events`). |

### Output (`DbMigrateReport or DbSweepReport or DbCompactReport or ExecutionPlan`)

| Field | Type | Required | Description |
|---|---|---|---|
| `after` | `integer (int64)` | no |  |
| `applied` | `integer (uint32)` | no | Number of migrations applied (or rolled back) in this call. |
| `before` | `integer (int64)` | no |  |
| `bytesAfter` | `integer (int64)` | no |  |
| `bytesBefore` | `integer (int64)` | no |  |
| `changes` | `PlannedChange[]` | no | The changes this verb would make. **Empty means "this verb has not implemented plan detail yet"**, NOT "nothing would change" — those are very different claims and a UI must not present the first as the second. `detailed` disambiguates them. |
| `confirmation` | `any` | no |  |
| `days` | `integer (uint32)` | no |  |
| `detailed` | `boolean` | no | Whether `changes` is a real enumeration. False = the generic gate response; the verb refused nothing, it simply cannot yet describe itself. |
| `direction` | `string` | no |  |
| `dryRun` | `boolean` | no | Always `true`. Nothing was changed. |
| `expiresAtMs` | `integer or null` | no | Unix milliseconds after which `activities.patch` answers `plan_expired`. |
| `howToExecute` | `string` | no | How to actually apply it. |
| `inputs` | `any` | no |  |
| `mode` | `string` | no |  |
| `planId` | `string or null` | no | Pass to `activities.patch` to run exactly this plan. Absent when the plan was not recorded, e.g. on a nested call. |
| `reaches` | `string[]` | no | The api-surface ops applying the plan may call. |
| `refusals` | `PlanRefusal[]` | no |  |
| `replay` | `JsonAny or null` | no | The exact args `activities.patch` replays, for a verb that pins what it planned instead of deciding again. Absent means the call's own args. |
| `risk` | `any` | no |  |
| `rowsRemoved` | `integer (uint64)` | no |  |
| `summary` | `string` | no | One-line human summary of the intent. |
| `table` | `string` | no |  |
| `tool` | `string` | no | Canonical `<domain>.<verb>` name of the tool that was planned. |
