# schedule

## `schedule.create`

Invoke a scheduled job immediately, out-of-band from the loop. Useful for testing schedule wiring without waiting for the next firing. `action=run` (the default and only action) runs the row's job now.

REST: `POST /api/v1/schedule.create` (`scheduleCreate`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `action` | `ScheduleCreateAction` | no | Which create action to run. Defaults to `run`. One of: `run`. |
| `dryRun` | `boolean` | no | Describe the change without applying it: returns an ExecutionPlan and changes nothing. Omitted or false applies the change. |
| `name` | `string` | yes | Schedule row name (the `name` in config_rows). Invokes the row's `job` immediately, out-of-band from the scheduler loop. |
| `peer` | `string` | no | Optional. Run this tool on a remote system over the mesh — universal peer-dispatch. Accepts the peer's machine_id (peer_id), hostname/display name, or LAN address (any of the three). Prefer the stable machine_id — the display name is mutable and can duplicate, in which case a name/addr selector is rejected as ambiguous and you must use the machine_id. Omit to run on the local host. |

### Output (`object or ExecutionPlan`)

| Field | Type | Required | Description |
|---|---|---|---|
| `changes` | `PlannedChange[]` | no | The changes this verb would make. **Empty means "this verb has not implemented plan detail yet"**, NOT "nothing would change" — those are very different claims and a UI must not present the first as the second. `detailed` disambiguates them. |
| `confirmation` | `any` | no |  |
| `detailed` | `boolean` | no | Whether `changes` is a real enumeration. False = the generic gate response; the verb refused nothing, it simply cannot yet describe itself. |
| `dryRun` | `boolean` | no | Always `true`. Nothing was changed. |
| `durationMs` | `integer (int64)` | no |  |
| `error` | `string or null` | no |  |
| `expiresAtMs` | `integer or null` | no | Unix milliseconds after which `activities.patch` answers `plan_expired`. |
| `howToExecute` | `string` | no | How to actually apply it. |
| `inputs` | `any` | no |  |
| `job` | `string` | no |  |
| `ok` | `boolean` | no |  |
| `planId` | `string or null` | no | Pass to `activities.patch` to run exactly this plan. Absent when the plan was not recorded, e.g. on a nested call. |
| `reaches` | `string[]` | no | The api-surface ops applying the plan may call. |
| `refusals` | `PlanRefusal[]` | no |  |
| `replay` | `JsonAny or null` | no | The exact args `activities.patch` replays, for a verb that pins what it planned instead of deciding again. Absent means the call's own args. |
| `risk` | `any` | no |  |
| `summary` | `string` | no | One-line human summary of the intent. |
| `tool` | `string` | no | Canonical `<domain>.<verb>` name of the tool that was planned. |

## `schedule.detail`

Show per-job last-run status from the scheduler_runs history. `view=status` (the default and only view) reports the run history.

REST: `POST /api/v1/schedule.detail` (`scheduleDetail`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `job` | `string or null` | no | If provided, return only this job's status. |
| `peer` | `string` | no | Optional. Run this tool on a remote system over the mesh — universal peer-dispatch. Accepts the peer's machine_id (peer_id), hostname/display name, or LAN address (any of the three). Prefer the stable machine_id — the display name is mutable and can duplicate, in which case a name/addr selector is rejected as ambiguous and you must use the machine_id. Omit to run on the local host. |
| `view` | `ScheduleDetailView` | no | Which facet to report. Defaults to `status`. One of: `status`. |

### Output (`object`)

| Field | Type | Required | Description |
|---|---|---|---|
| `jobs` | `JobStatus[]` | yes |  |

## `schedule.list`

List schedule rows with their next firing time.

REST: `POST /api/v1/schedule.list` (`scheduleList`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `cursor` | `string or null` | no | Opaque cursor from a previous page's `nextCursor`. Omit for the first page. |
| `host` | `string or null` | no | Filter by host_owner. |
| `limit` | `integer or null` | no | Max items to return this page (clamped to [1, 200]; default 50). |
| `peer` | `string` | no | Optional. Run this tool on a remote system over the mesh — universal peer-dispatch. Accepts the peer's machine_id (peer_id), hostname/display name, or LAN address (any of the three). Prefer the stable machine_id — the display name is mutable and can duplicate, in which case a name/addr selector is rejected as ambiguous and you must use the machine_id. Omit to run on the local host. |

### Output (`object`)

| Field | Type | Required | Description |
|---|---|---|---|
| `nextCursor` | `string or null` | no | Opaque cursor for the next page, or absent on the last page. |
| `schedules` | `ScheduleEntry[]` | yes |  |
| `total` | `integer or null` | no | Total schedules across all pages. |
