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
| `actCacheMaxAgeHours` | `integer or null` | no | act_runner cache entries older than this many hours are pruned. Default 24. |
| `appLogMaxMb` | `integer or null` | no | A plugin-declared app log location larger than this many MB is reported. Default 1024. |
| `autoCleanup` | `boolean or null` | no | Apply the safe cleanup classes on its own when a volume turns critical. Default false: the cleanup is offered and an operator approves it. |
| `autoLogRepair` | `boolean or null` | no | Apply the non-disruptive log repairs on their own (truncate, engine defaults, journald cap and vacuum, logrotate, act cache, idle runner restart). Default false: repairs are planned and an operator approves them. Engine restarts and container recreates always ask. |
| `ciCache` | `string or null` | no | CI slot cache root. Default `~/Library/Caches/orca-ci` on macOS, `~/.cache/orca-ci` elsewhere. |
| `ciCacheAutoPrune` | `boolean or null` | no | Prune the `ci-cache` class to its budget every hour, skipping locked slots, and notify what it freed. Default false. |
| `ciCacheBudgetGb` | `integer or null` | no | Size budget of the CI slot cache in GB; slots beyond it go oldest first. Default 40. |
| `ciCacheRoots` | `string[]` | no | Extra CI slot cache roots, absolute paths that may lie outside the home directory (e.g. a runner's dedicated cache volume). Used by the `ci-cache` class only; system directories are refused. |
| `containerLogMaxMb` | `integer or null` | no | A container log larger than this many MB is truncated in place. Default 200. |
| `critFreeGb` | `integer or null` | no | Critical when a volume has less than this many GB free. Default 10. |
| `critFreePct` | `integer or null` | no | Critical when a volume has less than this percent free. Default 5. |
| `devRoots` | `string[]` | no | Directories searched for Rust `target/` dirs and git worktrees. Default `~/code`. Each must lie strictly inside the home directory. |
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `fillHorizonHours` | `integer or null` | no | Flag a volume whose growth rate fills it within this many hours. Default 24. |
| `idleDays` | `integer or null` | no | A `target/` build untouched this many days is removable. Default 7. |
| `journalMaxMb` | `integer or null` | no | journald SystemMaxUse and vacuum target in MB. Default 1024. |
| `logMaxFiles` | `integer or null` | no | Rotated log files kept. Default 3. |
| `logMaxSizeMb` | `integer or null` | no | Engine and logrotate rotation size in MB. Default 50. |
| `sccacheBudgetGb` | `integer or null` | no | sccache is trimmed oldest first down to this many GB. Default 20. |
| `sccacheDir` | `string or null` | no | sccache directory. Default sccache's own per-OS location. |
| `scope` | `string or null` | no | `fleet`, `class:<name>` or `member:<id>`; the most specific scope's row applies whole. Defaults to this member. |
| `unrotatedMinMb` | `integer or null` | no | A `/var/log` file no logrotate rule covers is reported above this many MB. Default 100. |
| `warnFreeGb` | `integer or null` | no | Warn when a volume has less than this many GB free. Default 30. |
| `warnFreePct` | `integer or null` | no | Warn when a volume has less than this percent free. Default 15. |

### Output (`Mutation_for_DiskGuard`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `DiskGuard` | no | The disk guard settings in effect on this system: free-space thresholds, cleanup, log rotation and the CI cache roots, budget and prune. |
