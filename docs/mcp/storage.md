# storage

## `storage.detail`

Capacity/usage for a volume on a named backend. Errors if the provider is unknown or does not advertise the `usage` capability. Object stores that cannot report usage return a documented stub from the backend — this view surfaces whatever the backend implements without special-casing any kind.

REST: `POST /api/v1/storage.detail` (`storageDetail`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `id` | `string` | yes | Share/volume id to report on (`s3://bucket/prefix`, …). |
| `peer` | `string` | no | Optional. Run this tool on a remote system over the mesh — universal peer-dispatch. Accepts the peer's machine_id (peer_id), hostname/display name, or LAN address (any of the three). Prefer the stable machine_id — the display name is mutable and can duplicate, in which case a name/addr selector is rejected as ambiguous and you must use the machine_id. Omit to run on the local host. |
| `provider` | `string` | yes | Backend provider name (e.g. an object store). |
| `view` | `StorageDetailView` | no | Which facet to report. Defaults to `usage`. One of: `usage`. |

### Output (`object`)

| Field | Type | Required | Description |
|---|---|---|---|
| `availableBytes` | `integer (uint64)` | yes |  |
| `id` | `string` | yes |  |
| `totalBytes` | `integer (uint64)` | yes |  |
| `usedBytes` | `integer (uint64)` | yes |  |

## `storage.exports`

What this host *serves* to the network — the NFS/SMB server exports each registered backend publishes, distinct from the shares it mounts. Backends that don't advertise the `exports` capability are skipped; per-backend failures are collected into `errors` rather than failing the whole call. Empty until a backend implements `list_exports` (nfs reading `/etc/exports` / `showmount -e`, unraid reading share config).

REST: `POST /api/v1/storage.exports` (`storageExports`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `peer` | `string` | no | Optional. Run this tool on a remote system over the mesh — universal peer-dispatch. Accepts the peer's machine_id (peer_id), hostname/display name, or LAN address (any of the three). Prefer the stable machine_id — the display name is mutable and can duplicate, in which case a name/addr selector is rejected as ambiguous and you must use the machine_id. Omit to run on the local host. |
| `provider` | `string or null` | no | Restrict enumeration to a single backend by provider name. Empty = all backends that advertise the `exports` capability. |

### Output (`object`)

| Field | Type | Required | Description |
|---|---|---|---|
| `errors` | `StorageBackendError[]` | yes | Per-backend enumeration errors (non-fatal), keyed by provider name, so a single unreachable backend doesn't blank the whole listing. |
| `exports` | `ExportRow[]` | yes |  |

## `storage.list`

Every storage backend registered with this daemon, with the capabilities each advertises. Empty before any storage adapter has bootstrapped.

REST: `POST /api/v1/storage.list` (`storageList`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `cursor` | `string or null` | no | Opaque cursor from a previous page's `nextCursor`. Omit for the first page. |
| `limit` | `integer or null` | no | Max items to return this page (clamped to [1, 200]; default 50). |
| `peer` | `string` | no | Optional. Run this tool on a remote system over the mesh — universal peer-dispatch. Accepts the peer's machine_id (peer_id), hostname/display name, or LAN address (any of the three). Prefer the stable machine_id — the display name is mutable and can duplicate, in which case a name/addr selector is rejected as ambiguous and you must use the machine_id. Omit to run on the local host. |

### Output (`object`)

| Field | Type | Required | Description |
|---|---|---|---|
| `nextCursor` | `string or null` | no | Opaque cursor for the next page, or absent on the last page. |
| `providers` | `StorageProvider[]` | yes |  |
| `total` | `integer or null` | no | Total providers across all pages. |

## `storage.lock`

Lease a path on this member so the storage quota janitor leaves it, everything under it and anything containing it alone until the lease expires or is unlocked. Without orca, holding an exclusive flock on an `.orca-in-use` file inside a directory protects it the same way.

REST: `POST /api/v1/storage.lock` (`storageLock`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `dryRun` | `boolean` | no | Describe the change without applying it: returns an ExecutionPlan and changes nothing. Omitted or false applies the change. |
| `holder` | `string` | no | Who holds the lease, e.g. a job or user name. |
| `path` | `string` | no |  |
| `peer` | `string` | no | Optional. Run this tool on a remote system over the mesh — universal peer-dispatch. Accepts the peer's machine_id (peer_id), hostname/display name, or LAN address (any of the three). Prefer the stable machine_id — the display name is mutable and can duplicate, in which case a name/addr selector is rejected as ambiguous and you must use the machine_id. Omit to run on the local host. |
| `ttlSecs` | `integer or null` | no | Lease length. Default 1h; capped by the quota config's `maxLeaseSecs` (default 24h). |

### Output (`object or ExecutionPlan`)

| Field | Type | Required | Description |
|---|---|---|---|
| `changes` | `PlannedChange[]` | no | The changes this verb would make. **Empty means "this verb has not implemented plan detail yet"**, NOT "nothing would change" — those are very different claims and a UI must not present the first as the second. `detailed` disambiguates them. |
| `confirmation` | `any` | no |  |
| `detailed` | `boolean` | no | Whether `changes` is a real enumeration. False = the generic gate response; the verb refused nothing, it simply cannot yet describe itself. |
| `dryRun` | `boolean` | no | Always `true`. Nothing was changed. |
| `expiresAtMs` | `integer or null` | no | Unix milliseconds after which `activities.patch` answers `plan_expired`. |
| `expiresUnix` | `integer (uint64)` | no |  |
| `holder` | `string` | no |  |
| `howToExecute` | `string` | no | How to actually apply it. |
| `id` | `string (uuid)` | no |  |
| `inputs` | `any` | no |  |
| `path` | `string` | no |  |
| `planId` | `string or null` | no | Pass to `activities.patch` to run exactly this plan. Absent when the plan was not recorded, e.g. on a nested call. |
| `reaches` | `string[]` | no | The api-surface ops applying the plan may call. |
| `refusals` | `PlanRefusal[]` | no |  |
| `replay` | `JsonAny or null` | no | The exact args `activities.patch` replays, for a verb that pins what it planned instead of deciding again. Absent means the call's own args. |
| `risk` | `any` | no |  |
| `summary` | `string` | no | One-line human summary of the intent. |
| `tool` | `string` | no | Canonical `<domain>.<verb>` name of the tool that was planned. |

## `storage.overview`

Storage for the fleet or one system: each system's disk use and mount count, mounts and shares at a glance, disks filling up as attention, and this system's disk use over time.

REST: `POST /api/v1/storage.overview` (`storageOverview`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `peer` | `string` | no | Optional. Run this tool on a remote system over the mesh — universal peer-dispatch. Accepts the peer's machine_id (peer_id), hostname/display name, or LAN address (any of the three). Prefer the stable machine_id — the display name is mutable and can duplicate, in which case a name/addr selector is rejected as ambiguous and you must use the machine_id. Omit to run on the local host. |
| `scopeId` | `string or null` | no | The system to scope to, or none for the fleet. |

### Output (`object`)

| Field | Type | Required | Description |
|---|---|---|---|
| `attention` | `Attention[]` | yes |  |
| `headline` | `Segment[]` | yes |  |
| `health` | `HealthLevel` | yes | One of: `ok`, `unknown`, `warn`, `critical`. |
| `history` | `Series[]` | yes |  |
| `scopes` | `ScopeOption[]` | yes |  |
| `systems` | `StorageSystemRow[]` | yes |  |
| `tiles` | `Tile[]` | yes |  |
| `title` | `Segment[]` | yes |  |

## `storage.unlock`

Release a storage lease by id.

REST: `POST /api/v1/storage.unlock` (`storageUnlock`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `dryRun` | `boolean` | no | Describe the change without applying it: returns an ExecutionPlan and changes nothing. Omitted or false applies the change. |
| `id` | `string (uuid)` | yes | The lease id, from `storage lock`. |
| `peer` | `string` | no | Optional. Run this tool on a remote system over the mesh — universal peer-dispatch. Accepts the peer's machine_id (peer_id), hostname/display name, or LAN address (any of the three). Prefer the stable machine_id — the display name is mutable and can duplicate, in which case a name/addr selector is rejected as ambiguous and you must use the machine_id. Omit to run on the local host. |

### Output (`object or ExecutionPlan`)

| Field | Type | Required | Description |
|---|---|---|---|
| `changes` | `PlannedChange[]` | no | The changes this verb would make. **Empty means "this verb has not implemented plan detail yet"**, NOT "nothing would change" — those are very different claims and a UI must not present the first as the second. `detailed` disambiguates them. |
| `confirmation` | `any` | no |  |
| `detailed` | `boolean` | no | Whether `changes` is a real enumeration. False = the generic gate response; the verb refused nothing, it simply cannot yet describe itself. |
| `dryRun` | `boolean` | no | Always `true`. Nothing was changed. |
| `expiresAtMs` | `integer or null` | no | Unix milliseconds after which `activities.patch` answers `plan_expired`. |
| `expiresUnix` | `integer (uint64)` | no |  |
| `holder` | `string` | no |  |
| `howToExecute` | `string` | no | How to actually apply it. |
| `id` | `string (uuid)` | no |  |
| `inputs` | `any` | no |  |
| `path` | `string` | no |  |
| `planId` | `string or null` | no | Pass to `activities.patch` to run exactly this plan. Absent when the plan was not recorded, e.g. on a nested call. |
| `reaches` | `string[]` | no | The api-surface ops applying the plan may call. |
| `refusals` | `PlanRefusal[]` | no |  |
| `replay` | `JsonAny or null` | no | The exact args `activities.patch` replays, for a verb that pins what it planned instead of deciding again. Absent means the call's own args. |
| `risk` | `any` | no |  |
| `summary` | `string` | no | One-line human summary of the intent. |
| `tool` | `string` | no | Canonical `<domain>.<verb>` name of the tool that was planned. |
