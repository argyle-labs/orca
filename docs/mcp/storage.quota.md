# storage.quota

## `storage.quota.config.upsert`

Replace the storage quota config at one scope after validating it: bases may not be `/`, `$HOME`, its ancestors or system directories (fleet and class bases are checked for shape only, as existence is per member), the floor is capped at 90%, and every root must be a valid path or glob. Only rows this member wrote count; replicated rows are ignored.

REST: `POST /api/v1/storage.quota.config.upsert` (`storageQuotaConfigUpsert`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `autoApply` | `boolean or null` | no | Let the scheduled janitor delete on its own. Default false: it proposes the plan to a grant holder, who applies it with `storage.quota.enforce`. |
| `bases` | `string[]` | no | Directories every root must resolve strictly inside. `/`, `$HOME`, its ancestors and system directories are refused. The most specific scope that sets bases replaces every broader scope's bases. |
| `budgets` | `ClassBudget[]` | no | Per-class budgets. On the CLI, one JSON object per flag: `--budgets '{"class":"cargo-target","budgetBytes":1,"roots":["~/code/*/target"]}'`. |
| `buildCacheKeepBytes` | `integer or null` | no | Prune every container runtime's build cache down to this many bytes on every run. Absent leaves build caches alone. `dockerBuildCacheKeepBytes` is read as an alias so rows stored under the earlier key still apply. |
| `dryRun` | `boolean` | no | Describe the change without applying it: returns an ExecutionPlan and changes nothing. Omitted or false applies the change. |
| `enabled` | `boolean or null` | no | Run the janitor on the scheduler. The verbs work whenever budgets exist. |
| `floorMaxBytes` | `integer or null` | no | Most bytes floor eviction may delete per run. Default 50 GiB. |
| `floorMaxUnits` | `integer or null` | no | Most items floor eviction may delete per run. Default 20. |
| `floorMinAgeSecs` | `integer or null` | no | Floor eviction only takes items untouched for at least this long. Default 6h. |
| `floorPct` | `integer or null` | no | Minimum free space per volume, percent of its size. Default 15, max 90. |
| `maxLeaseSecs` | `integer or null` | no | Longest `storage.lock` lease this member grants. Default 24h. |
| `peer` | `string` | no | Optional. Run this tool on a remote system over the mesh — universal peer-dispatch. Accepts the peer's machine_id (peer_id), hostname/display name, or LAN address (any of the three). Prefer the stable machine_id — the display name is mutable and can duplicate, in which case a name/addr selector is rejected as ambiguous and you must use the machine_id. Omit to run on the local host. |
| `pruneDanglingImages` | `boolean or null` | no | Remove every container runtime's dangling images on every run. |
| `scope` | `string or null` | no | `fleet`, `class:<name>` (e.g. `class:ci-runner`) or `member:<id>`; the most specific scope wins per field and per path class. Defaults to this member. |

### Output (`object or ExecutionPlan`)

| Field | Type | Required | Description |
|---|---|---|---|
| `changes` | `PlannedChange[]` | no | The changes this verb would make. **Empty means "this verb has not implemented plan detail yet"**, NOT "nothing would change" — those are very different claims and a UI must not present the first as the second. `detailed` disambiguates them. |
| `config` | `QuotaConfig` | no |  |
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

## `storage.quota.enforce`

Delete items older than their class's max age, then least-recently-used items in rebuildable path classes (`cargo-target`, `ci-cache`, `sccache`, `tmp`) until every class is within budget, then (bounded by min age and per-run caps) until every volume is above the free floor. Never touches anything outside a declared root, and skips items whose cargo/CI lock is held. With `buildCacheKeepBytes` set, also prunes the build cache of every container runtime that supports it; with `pruneDanglingImages`, removes their dangling images. `dryRun` lists exactly what would be deleted and deletes nothing.

REST: `POST /api/v1/storage.quota.enforce` (`storageQuotaEnforce`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `peer` | `string` | no | Optional. Run this tool on a remote system over the mesh — universal peer-dispatch. Accepts the peer's machine_id (peer_id), hostname/display name, or LAN address (any of the three). Prefer the stable machine_id — the display name is mutable and can duplicate, in which case a name/addr selector is rejected as ambiguous and you must use the machine_id. Omit to run on the local host. |

### Output (`object`)

| Field | Type | Required | Description |
|---|---|---|---|
| `buildCache` | `BuildCachePrune[]` | no |  |
| `danglingImages` | `DanglingImagePrune[]` | no |  |
| `dryRun` | `boolean` | yes |  |
| `evictions` | `Eviction[]` | yes |  |
| `expiredLeases` | `Lease[]` | no | Storage leases past their expiry: listed on a dry run, dropped otherwise. |
| `floorShortfalls` | `FloorShortfall[]` | no |  |
| `freedBytes` | `integer (uint64)` | yes |  |
| `refusedBases` | `RefusedRoot[]` | no | Configured bases refused on this member; nothing under them was considered. |
| `refusedRoots` | `RefusedRoot[]` | no |  |

## `storage.quota.list`

Usage of each declared path class against its budget, and free space of every volume a root lives on against the free floor. Reads only; results are cached for a minute.

REST: `POST /api/v1/storage.quota.list` (`storageQuotaList`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `peer` | `string` | no | Optional. Run this tool on a remote system over the mesh — universal peer-dispatch. Accepts the peer's machine_id (peer_id), hostname/display name, or LAN address (any of the three). Prefer the stable machine_id — the display name is mutable and can duplicate, in which case a name/addr selector is rejected as ambiguous and you must use the machine_id. Omit to run on the local host. |

### Output (`object`)

| Field | Type | Required | Description |
|---|---|---|---|
| `classes` | `ClassReport[]` | yes |  |
| `configured` | `boolean` | yes |  |
| `enabled` | `boolean` | yes |  |
| `floorPct` | `integer (uint8)` | yes |  |
| `ignoredLayers` | `string[]` | no | Stored scopes skipped because their writer could not be trusted, as `name@owner`. |
| `layers` | `string[]` | no | Scopes the effective config was merged from, least specific first. |
| `refusedBases` | `RefusedRoot[]` | no |  |
| `volumes` | `VolumeReport[]` | yes |  |
