# ci.runner

## `ci.runner.env.set`

Set or remove allowlisted keys (`CI_TARGET_CACHE_*`, `SCCACHE_*`, `CARGO_TERM_*`, `CARGO_INCREMENTAL`, `RUST_BACKTRACE`, `RUST_LOG`; never a key naming a token, secret, key, password or credential) in this system's act_runner `runner.envs`, then restart the runner so jobs see them. The config is edited as text, so comments and ordering survive, and written atomically with its existing mode; a root-owned config is edited by orca's privileged helper, which takes only the key changes and refuses any edit outside `runner.envs` or a group/world-writable or setuid file. Values are never reported. The restart happens only once the forge plugin, asked through the endpoint whose address matches the runner's registration, reports the runner idle, waiting up to `idleTimeoutSecs`; a busy, offline or unknown runner is left with the restart pending. The service is the OpenRC service, systemd unit or launchd agent whose definition references the runner's config directory. `dryRun` returns the plan and changes nothing.

REST: `POST /api/v1/ci.runner.env.set` (`ciRunnerEnvSet`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `endpoint` | `string or null` | no | Forge endpoint the runner is registered with, as the forge plugin names it (`orca gitea list`). Its address must match the runner's registration. Without it the forge cannot be asked whether the runner is idle, so the restart is left pending. |
| `forge` | `string or null` | no | Forge plugin to ask, when more than one reports runner status. |
| `idleTimeoutSecs` | `integer or null` | no | How long to wait for the forge to report the runner idle before leaving the restart pending. Default 600. |
| `peer` | `string` | no | Optional. Run this tool on a remote system over the mesh — universal peer-dispatch. Accepts the peer's machine_id (peer_id), hostname/display name, or LAN address (any of the three). Prefer the stable machine_id — the display name is mutable and can duplicate, in which case a name/addr selector is rejected as ambiguous and you must use the machine_id. Omit to run on the local host. |
| `set` | `EnvAssignment[]` | no | `KEY=VALUE` to set in `runner.envs`; repeatable. |
| `unset` | `string[]` | no | Key to remove from `runner.envs`; repeatable. |

### Output (`ExecutionPlan or CiRunnerEnvReport`)

| Field | Type | Required | Description |
|---|---|---|---|
| `changes` | `PlannedChange[]` | no | The changes this verb would make. **Empty means "this verb has not implemented plan detail yet"**, NOT "nothing would change" — those are very different claims and a UI must not present the first as the second. `detailed` disambiguates them. |
| `config` | `string` | no |  |
| `confirmation` | `any` | no |  |
| `detailed` | `boolean` | no | Whether `changes` is a real enumeration. False = the generic gate response; the verb refused nothing, it simply cannot yet describe itself. |
| `dryRun` | `boolean` | no | Always `true`. Nothing was changed. |
| `expiresAtMs` | `integer or null` | no | Unix milliseconds after which `activities.patch` answers `plan_expired`. |
| `howToExecute` | `string` | no | How to actually apply it. |
| `inputs` | `any` | no |  |
| `planId` | `string or null` | no | Pass to `activities.patch` to run exactly this plan. Absent when the plan was not recorded, e.g. on a nested call. |
| `reaches` | `string[]` | no | The api-surface ops applying the plan may call. |
| `refusals` | `PlanRefusal[]` | no |  |
| `replay` | `JsonAny or null` | no | The exact args `activities.patch` replays, for a verb that pins what it planned instead of deciding again. Absent means the call's own args. |
| `restart` | `RunnerRestart` | no |  |
| `risk` | `any` | no |  |
| `summary` | `string` | no | One-line human summary of the intent. |
| `tool` | `string` | no | Canonical `<domain>.<verb>` name of the tool that was planned. |
