# system.cron

## `system.cron.diff`

Preview a crontab edit: the before/after text and diff, plus the `expectedCurrent` hash to hand to `system.cron.update`. Changes nothing.

REST: `POST /api/v1/system.cron.diff` (`systemCronDiff`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `action` | `CronAction or null` | no | Edit to make: `enable`, `disable`, `add` or `remove`. One of: `enable`, `disable`, `add`, `remove`. |
| `command` | `string or null` | no | `enable`/`disable`/`remove`: select the job whose command is exactly this. `add`: the command to run. |
| `expectedCurrent` | `string or null` | no | `update`: hash from `system.cron.list`/`diff`; the edit is refused if the live crontab no longer matches it. |
| `line` | `integer or null` | no | `enable`/`disable`/`remove`: select the job on this 1-based line. |
| `marker` | `string or null` | no | `disable`: comment line written above the disabled job. |
| `peer` | `string` | no | Optional. Run this tool on a remote system over the mesh — universal peer-dispatch. Accepts the peer's machine_id (peer_id), hostname/display name, or LAN address (any of the three). Prefer the stable machine_id — the display name is mutable and can duplicate, in which case a name/addr selector is rejected as ambiguous and you must use the machine_id. Omit to run on the local host. |
| `schedule` | `string or null` | no | `add`: five time fields or an `@keyword`. |
| `user` | `string` | no | Login name whose crontab to edit. |

### Output (`object`)

| Field | Type | Required | Description |
|---|---|---|---|
| `after` | `string` | yes |  |
| `applied` | `boolean` | yes | True only when the new crontab was installed and read back identical. |
| `before` | `string` | yes |  |
| `changed` | `boolean` | yes | False when the edit was a no-op. |
| `diff` | `string[]` | yes | Changed lines, `-` removed / `+` added. |
| `expectedCurrent` | `string` | yes | sha256 of `before`. |
| `user` | `string` | yes |  |

## `system.cron.list`

Read a user's crontab on this host.

REST: `POST /api/v1/system.cron.list` (`systemCronList`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `peer` | `string` | no | Optional. Run this tool on a remote system over the mesh — universal peer-dispatch. Accepts the peer's machine_id (peer_id), hostname/display name, or LAN address (any of the three). Prefer the stable machine_id — the display name is mutable and can duplicate, in which case a name/addr selector is rejected as ambiguous and you must use the machine_id. Omit to run on the local host. |
| `user` | `string` | no | Login name whose crontab to read. |

### Output (`object`)

| Field | Type | Required | Description |
|---|---|---|---|
| `entries` | `CronEntry[]` | yes | Job lines, enabled and commented out. Env, comment and blank lines are only in `raw`. |
| `hash` | `string` | yes | sha256 of `raw`; pass as `expectedCurrent` to `system.cron.update`. |
| `raw` | `string` | yes |  |
| `user` | `string` | yes |  |

## `system.cron.update`

Edit a user's crontab: enable, disable, add or remove a job. Requires `expectedCurrent` (from `system.cron.list`/`diff`) and refuses if the crontab changed since. Installs via `crontab -`, reads it back, and reinstalls the previous crontab if the read-back differs. Users other than the daemon's own must be listed in `/etc/orca/cron-users`; root never is.

REST: `POST /api/v1/system.cron.update` (`systemCronUpdate`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `action` | `CronAction or null` | no | Edit to make: `enable`, `disable`, `add` or `remove`. One of: `enable`, `disable`, `add`, `remove`. |
| `command` | `string or null` | no | `enable`/`disable`/`remove`: select the job whose command is exactly this. `add`: the command to run. |
| `dryRun` | `boolean` | no | Describe the change without applying it: returns an ExecutionPlan and changes nothing. Omitted or false applies the change. |
| `expectedCurrent` | `string or null` | no | `update`: hash from `system.cron.list`/`diff`; the edit is refused if the live crontab no longer matches it. |
| `line` | `integer or null` | no | `enable`/`disable`/`remove`: select the job on this 1-based line. |
| `marker` | `string or null` | no | `disable`: comment line written above the disabled job. |
| `peer` | `string` | no | Optional. Run this tool on a remote system over the mesh — universal peer-dispatch. Accepts the peer's machine_id (peer_id), hostname/display name, or LAN address (any of the three). Prefer the stable machine_id — the display name is mutable and can duplicate, in which case a name/addr selector is rejected as ambiguous and you must use the machine_id. Omit to run on the local host. |
| `schedule` | `string or null` | no | `add`: five time fields or an `@keyword`. |
| `user` | `string` | no | Login name whose crontab to edit. |

### Output (`object or ExecutionPlan`)

| Field | Type | Required | Description |
|---|---|---|---|
| `after` | `string` | no |  |
| `applied` | `boolean` | no | True only when the new crontab was installed and read back identical. |
| `before` | `string` | no |  |
| `changed` | `boolean` | no | False when the edit was a no-op. |
| `changes` | `PlannedChange[]` | no | The changes this verb would make. **Empty means "this verb has not implemented plan detail yet"**, NOT "nothing would change" — those are very different claims and a UI must not present the first as the second. `detailed` disambiguates them. |
| `confirmation` | `any` | no |  |
| `detailed` | `boolean` | no | Whether `changes` is a real enumeration. False = the generic gate response; the verb refused nothing, it simply cannot yet describe itself. |
| `diff` | `string[]` | no | Changed lines, `-` removed / `+` added. |
| `dryRun` | `boolean` | no | Always `true`. Nothing was changed. |
| `expectedCurrent` | `string` | no | sha256 of `before`. |
| `expiresAtMs` | `integer or null` | no | Unix milliseconds after which `activities.patch` answers `plan_expired`. |
| `howToExecute` | `string` | no | How to actually apply it. |
| `inputs` | `any` | no |  |
| `planId` | `string or null` | no | Pass to `activities.patch` to run exactly this plan. Absent when the plan was not recorded, e.g. on a nested call. |
| `reaches` | `string[]` | no | The api-surface ops applying the plan may call. |
| `refusals` | `PlanRefusal[]` | no |  |
| `replay` | `JsonAny or null` | no | The exact args `activities.patch` replays, for a verb that pins what it planned instead of deciding again. Absent means the call's own args. |
| `risk` | `any` | no |  |
| `summary` | `string` | no | One-line human summary of the intent. |
| `tool` | `string` | no | Canonical `<domain>.<verb>` name of the tool that was planned. |
| `user` | `string` | no |  |
