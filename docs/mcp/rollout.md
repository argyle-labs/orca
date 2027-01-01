# rollout

## `rollout.control`

Pause, resume, skip or force a roll plan. `pause` stops after the system in flight; `resume` continues in maintenance windows and retries the failed systems of a halted ring; `skip` abandons the release; `force` rolls the next ring now, ignoring windows, and needs `confirm`. Changes the recorded plan only; the controller acts on it within a minute. `dryRun` checks the action without changing anything.

REST: `POST /api/v1/rollout.control` (`rolloutControl`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `action` | `ControlAction` | no | What to do to the plan. One of: `pause`, `resume`, `skip`, `force`. |
| `confirm` | `boolean` | no | Confirm a `force`. Without it, `force` only describes what it would do and changes nothing. |
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `id` | `string (uuid)` | yes | The plan id, from `rollout list`. |
| `peer` | `string` | no | Optional. Run this tool on a remote system over the mesh — universal peer-dispatch. Accepts the peer's machine_id (peer_id), hostname/display name, or LAN address (any of the three). Prefer the stable machine_id — the display name is mutable and can duplicate, in which case a name/addr selector is rejected as ambiguous and you must use the machine_id. Omit to run on the local host. |

### Output (`object`)

| Field | Type | Required | Description |
|---|---|---|---|
| `message` | `string` | yes |  |
| `outcome` | `ControlOutcome` | yes | One of: `applied`, `previewed`, `needs_confirmation`. |
| `state` | `any` | yes |  |

## `rollout.detail`

One roll plan in full: the verified release, the policy revision it came from, every ring and target with its status, and every held system with the reason. Read-only.

REST: `POST /api/v1/rollout.detail` (`rolloutDetail`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `id` | `string (uuid)` | yes | The plan id, from `rollout list`. |
| `peer` | `string` | no | Optional. Run this tool on a remote system over the mesh — universal peer-dispatch. Accepts the peer's machine_id (peer_id), hostname/display name, or LAN address (any of the three). Prefer the stable machine_id — the display name is mutable and can duplicate, in which case a name/addr selector is rejected as ambiguous and you must use the machine_id. Omit to run on the local host. |

### Output (`object`)

| Field | Type | Required | Description |
|---|---|---|---|
| `audit` | `AuditEntry[]` | yes | Every audited step of this plan, oldest first. |
| `plan` | `RolloutPlan` | yes | A recorded roll of one verified release to the systems that follow its channel, ring by ring. |

## `rollout.list`

List recorded roll plans with their progress, and what the controller last saw on each release feed it watches. `--scope history` lists finished plans. Read-only; answers from the controller's records.

REST: `POST /api/v1/rollout.list` (`rolloutList`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `cursor` | `integer or null` | no | Opaque cursor from a previous page's `nextCursor`. Omit for the first page. |
| `limit` | `integer or null` | no | Most plans to return, newest first (default 50, at most 500). |
| `peer` | `string` | no | Optional. Run this tool on a remote system over the mesh — universal peer-dispatch. Accepts the peer's machine_id (peer_id), hostname/display name, or LAN address (any of the three). Prefer the stable machine_id — the display name is mutable and can duplicate, in which case a name/addr selector is rejected as ambiguous and you must use the machine_id. Omit to run on the local host. |
| `scope` | `PlanScope` | no | Active plans (default), finished ones, or all. One of: `active`, `history`, `all`. |

### Output (`object`)

| Field | Type | Required | Description |
|---|---|---|---|
| `nextCursor` | `integer or null` | no | Cursor for the next page, absent on the last page. |
| `plans` | `PlanSummary[]` | yes |  |
| `releases` | `ReleaseWatch[]` | yes | What the controller last saw on every release feed it watches. |
| `total` | `integer (uint)` | yes | Plans in this scope across every page. |

## `rollout.overview`

Every rollout plan and watched release, counted by state, with halted rollouts as attention.

REST: `POST /api/v1/rollout.overview` (`rolloutOverview`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `peer` | `string` | no | Optional. Run this tool on a remote system over the mesh — universal peer-dispatch. Accepts the peer's machine_id (peer_id), hostname/display name, or LAN address (any of the three). Prefer the stable machine_id — the display name is mutable and can duplicate, in which case a name/addr selector is rejected as ambiguous and you must use the machine_id. Omit to run on the local host. |

### Output (`object`)

| Field | Type | Required | Description |
|---|---|---|---|
| `actions` | `AllowedAction[]` | yes |  |
| `attention` | `Attention[]` | yes |  |
| `blocks` | `Block[]` | yes |  |
| `headline` | `Segment[]` | yes |  |
| `health` | `HealthLevel` | yes | One of: `ok`, `unknown`, `warn`, `critical`. |
| `subtitle` | `array or null` | no |  |
| `tiles` | `Tile[]` | yes |  |
| `title` | `Segment[]` | yes |  |
