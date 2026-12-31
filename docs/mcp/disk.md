# disk

## `disk.cleanup`

Plan freeing disk space on this system from rebuildable data only: Rust `target/` output under the dev roots idle for `idleDays` (skipping any whose cargo lock is held, whose checkout a build process works in, or whose checkout has uncommitted changes), CI slots beyond the cache budget oldest first, sccache trimmed oldest first to its budget, the Go build cache, npm's cache and unreferenced pnpm packages, and, only when `worktrees` is named, clean idle worktrees whose branch is merged into the remote default branch. The plan pins every item with its size and last use; `activities.patch` removes only those, re-checking each and skipping any that changed. Without pinned items the verb only plans. Never touches VM disks, user data or anything outside the configured roots, and refuses to run as root.

REST: `POST /api/v1/disk.cleanup` (`diskCleanup`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `classes` | `CleanupClass[]` | no | Which classes to plan; repeatable. Empty means every class except `worktrees`, which is planned only when named. One of: `rust-targets`, `ci-cache`, `sccache`, `go-cache`, `package-caches`, `worktrees`. |
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `items` | `PinnedItem[]` | no | The exact items a dry run pinned. The plan fills these in and `activities.patch` replays them; without items the verb only plans. |
| `peer` | `string` | no | Optional. Run this tool on a remote system over the mesh — universal peer-dispatch. Accepts the peer's machine_id (peer_id), hostname/display name, or LAN address (any of the three). Prefer the stable machine_id — the display name is mutable and can duplicate, in which case a name/addr selector is rejected as ambiguous and you must use the machine_id. Omit to run on the local host. |

### Output (`ExecutionPlan or DiskCleanupReport`)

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
| `items` | `CleanupItem[]` | no |  |
| `planId` | `string or null` | no | Pass to `activities.patch` to run exactly this plan. Absent when the plan was not recorded, e.g. on a nested call. |
| `reaches` | `string[]` | no | The api-surface ops applying the plan may call. |
| `refusals` | `PlanRefusal[]` | no |  |
| `replay` | `JsonAny or null` | no | The exact args `activities.patch` replays, for a verb that pins what it planned instead of deciding again. Absent means the call's own args. |
| `risk` | `any` | no |  |
| `summary` | `string` | no | One-line human summary of the intent. |
| `tool` | `string` | no | Canonical `<domain>.<verb>` name of the tool that was planned. |
