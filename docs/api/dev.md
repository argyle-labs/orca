# dev

The isolated dev overlay on this system: a daemon built from a working checkout on its own home and port, beside the untouched prod daemon.

## Operations

### `dev_get`

Read dev.

| Method | Path | Operation | Needs |
|---|---|---|---|
| `GET` | `/v1/dev` | `dev_get` | — |

#### Response 200 (`DevInstance`)

| Field | Type | Required | Description |
|---|---|---|---|
| `checkout` | `string or null` | no |  |
| `devHome` | `string or null` | no | The `ORCA_HOME` that drives the overlay. |
| `dirty` | `boolean or null` | no |  |
| `gitRev` | `string or null` | no |  |
| `httpPort` | `integer or null` | no | The `ORCA_HTTP_PORT` that drives the overlay. |
| `pid` | `integer or null` | no |  |
| `running` | `boolean` | yes |  |

#### Errors

| Status | Description | Type |
|---|---|---|
| `4XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |
| `5XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |

### `dev_patch`

Set fields of dev; `dryRun` returns the plan.

| Method | Path | Operation | Needs |
|---|---|---|---|
| `PATCH` | `/v1/dev` | `dev_patch` | — |

#### Parameters

| Name | In | Type | Required | Description |
|---|---|---|---|---|
| `dryRun` | query | `boolean` | no |  |

#### Request (`PatchArgs_for_Singleton_and_DevChanges_changes`)

| Field | Type | Required | Description |
|---|---|---|---|
| `enabled` | `boolean or null` | no | `true` brings the overlay up from `path`; `false` stops it. |
| `path` | `string or null` | no | The working-checkout repo root; the git toplevel of the daemon's cwd when omitted. |
| `purge` | `boolean` | no | With `enabled: false`, also remove the dev home. |
| `sync` | `boolean` | no | `git pull --ff-only` the cloned dev repo. |

#### Response 200 (`Mutation_for_DevInstance`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `DevInstance` | no | The isolated dev overlay on this system: a daemon built from a working checkout on its own home and port, beside the untouched prod daemon. |

#### Errors

| Status | Description | Type |
|---|---|---|
| `4XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |
| `5XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |

## Types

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

## Example

```sh
curl -H "Authorization: Bearer $ORCA_TOKEN" "$ORCA_URL/v1/dev"
```
