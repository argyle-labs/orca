# disk-guard

## `disk-guard_get`

Read disk-guard.

REST: `GET /v1/disk-guard` (`disk-guard_get`)

### Input

None.

### Output (`DiskGuard`)

| Field | Type | Required | Description |
|---|---|---|---|
| `config` | `DiskGuardConfig` | yes |  |
| `scope` | `string or null` | no | The scope an upsert wrote; absent on a read, which answers the most specific scope in effect. |
| `warning` | `string or null` | no |  |

## `disk-guard_upsert`

Create or replace disk-guard by its natural key; `dryRun` returns the plan.

REST: `PUT /v1/disk-guard` (`disk-guard_upsert`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `config` | `DiskGuardConfig` | no | The settings to store; an omitted one goes back to its default. |
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `scope` | `string or null` | no | `fleet`, `class:<name>` or `member:<id>`; the most specific scope's row applies whole. Defaults to this member. |

### Output (`Mutation_for_DiskGuard`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `DiskGuard` | no | The disk guard settings in effect on this system: free-space thresholds, cleanup, log rotation and the CI cache roots, budget and prune. |
