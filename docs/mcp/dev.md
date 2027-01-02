# dev

## `dev_get`

Read dev.

REST: `GET /v1/dev` (`dev_get`)

### Input

None.

### Output (`DevInstance`)

| Field | Type | Required | Description |
|---|---|---|---|
| `checkout` | `string or null` | no |  |
| `devHome` | `string or null` | no | The `ORCA_HOME` that drives the overlay. |
| `dirty` | `boolean or null` | no |  |
| `gitRev` | `string or null` | no |  |
| `httpPort` | `integer or null` | no | The `ORCA_HTTP_PORT` that drives the overlay. |
| `pid` | `integer or null` | no |  |
| `running` | `boolean` | yes |  |

## `dev_patch`

Set fields of dev; `dryRun` returns the plan.

REST: `PATCH /v1/dev` (`dev_patch`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `enabled` | `boolean or null` | no | `true` brings the overlay up from `path`; `false` stops it. |
| `path` | `string or null` | no | The working-checkout repo root; the git toplevel of the daemon's cwd when omitted. |
| `purge` | `boolean` | no | With `enabled: false`, also remove the dev home. |
| `sync` | `boolean` | no | `git pull --ff-only` the cloned dev repo. |

### Output (`Mutation_for_DevInstance`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `DevInstance` | no | The isolated dev overlay on this system: a daemon built from a working checkout on its own home and port, beside the untouched prod daemon. |
