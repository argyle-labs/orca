# disk.guard

## `disk.guard.config.upsert`

Replace the low-disk monitor and cleanup config at one scope: free-space thresholds, the dev roots searched for build output and worktrees, cache locations and budgets, and whether the safe cleanup classes may run on their own at critical level.

REST: `POST /api/v1/disk.guard.config.upsert` (`diskGuardConfigUpsert`)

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
| `dryRun` | `boolean` | no | Describe the change without applying it: returns an ExecutionPlan and changes nothing. Omitted or false applies the change. |
| `fillHorizonHours` | `integer or null` | no | Flag a volume whose growth rate fills it within this many hours. Default 24. |
| `idleDays` | `integer or null` | no | A `target/` build untouched this many days is removable. Default 7. |
| `journalMaxMb` | `integer or null` | no | journald SystemMaxUse and vacuum target in MB. Default 1024. |
| `logMaxFiles` | `integer or null` | no | Rotated log files kept. Default 3. |
| `logMaxSizeMb` | `integer or null` | no | Engine and logrotate rotation size in MB. Default 50. |
| `peer` | `string` | no | Optional. Run this tool on a remote system over the mesh — universal peer-dispatch. Accepts the peer's machine_id (peer_id), hostname/display name, or LAN address (any of the three). Prefer the stable machine_id — the display name is mutable and can duplicate, in which case a name/addr selector is rejected as ambiguous and you must use the machine_id. Omit to run on the local host. |
| `sccacheBudgetGb` | `integer or null` | no | sccache is trimmed oldest first down to this many GB. Default 20. |
| `sccacheDir` | `string or null` | no | sccache directory. Default sccache's own per-OS location. |
| `scope` | `string or null` | no | `fleet`, `class:<name>` or `member:<id>`; the most specific scope's row applies whole. Defaults to this member. |
| `unrotatedMinMb` | `integer or null` | no | A `/var/log` file no logrotate rule covers is reported above this many MB. Default 100. |
| `warnFreeGb` | `integer or null` | no | Warn when a volume has less than this many GB free. Default 30. |
| `warnFreePct` | `integer or null` | no | Warn when a volume has less than this percent free. Default 15. |

### Output (`object or ExecutionPlan`)

| Field | Type | Required | Description |
|---|---|---|---|
| `changes` | `PlannedChange[]` | no | The changes this verb would make. **Empty means "this verb has not implemented plan detail yet"**, NOT "nothing would change" — those are very different claims and a UI must not present the first as the second. `detailed` disambiguates them. |
| `config` | `DiskGuardConfig` | no |  |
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
| `risk` | `any` | no |  |
| `scope` | `string` | no |  |
| `summary` | `string` | no | One-line human summary of the intent. |
| `tool` | `string` | no | Canonical `<domain>.<verb>` name of the tool that was planned. |
| `warning` | `string or null` | no |  |
