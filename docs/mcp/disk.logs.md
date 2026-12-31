# disk.logs

## `disk.logs.repair`

Plan, then apply, repairs for runaway logs on this system: set the engine's log default (`logMaxSizeMb` x `logMaxFiles`) and restart the engine through its runtime adapter, truncate oversized container logs in place without stopping the container, recreate containers through their runtime adapter so they take the bounded options, cap and vacuum journald, add logrotate coverage for unrotated `/var/log` files, lower a verbose app's log level through its `app_logs` provider, prune act_runner cache entries by age, and restart a runner holding deleted files open only while no `GITEA-ACTIONS-TASK-*` container runs. Without pinned actions the verb only plans; `activities.patch` replays exactly the pinned actions, and host repairs are re-checked as root.

REST: `POST /api/v1/disk.logs.repair` (`diskLogsRepair`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `actions` | `LogAction[]` | no | The exact repairs a dry run pinned. Without actions the verb audits and plans every repair the findings name; `activities.patch` replays them. |
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `peer` | `string` | no | Optional. Run this tool on a remote system over the mesh — universal peer-dispatch. Accepts the peer's machine_id (peer_id), hostname/display name, or LAN address (any of the three). Prefer the stable machine_id — the display name is mutable and can duplicate, in which case a name/addr selector is rejected as ambiguous and you must use the machine_id. Omit to run on the local host. |

### Output (`ExecutionPlan or LogRepairReport`)

| Field | Type | Required | Description |
|---|---|---|---|
| `changes` | `PlannedChange[]` | no | The changes this verb would make. **Empty means "this verb has not implemented plan detail yet"**, NOT "nothing would change" — those are very different claims and a UI must not present the first as the second. `detailed` disambiguates them. |
| `confirmation` | `any` | no |  |
| `detailed` | `boolean` | no | Whether `changes` is a real enumeration. False = the generic gate response; the verb refused nothing, it simply cannot yet describe itself. |
| `dryRun` | `boolean` | no | Always `true`. Nothing was changed. |
| `expiresAtMs` | `integer or null` | no | Unix milliseconds after which `activities.patch` answers `plan_expired`. |
| `freedBytes` | `integer (uint64)` | no |  |
| `howToExecute` | `string` | no | How to actually apply it. |
| `inputs` | `any` | no |  |
| `items` | `LogRepairItem[]` | no |  |
| `planId` | `string or null` | no | Pass to `activities.patch` to run exactly this plan. Absent when the plan was not recorded, e.g. on a nested call. |
| `reaches` | `string[]` | no | The api-surface ops applying the plan may call. |
| `refusals` | `PlanRefusal[]` | no |  |
| `replay` | `JsonAny or null` | no | The exact args `activities.patch` replays, for a verb that pins what it planned instead of deciding again. Absent means the call's own args. |
| `risk` | `any` | no |  |
| `summary` | `string` | no | One-line human summary of the intent. |
| `tool` | `string` | no | Canonical `<domain>.<verb>` name of the tool that was planned. |
