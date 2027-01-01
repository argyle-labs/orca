# storage.replication

## `storage.replication.create`

Register a new storage.replication endpoint. Errors if `name` is already taken.

REST: `POST /api/v1/storage.replication.create` (`storageReplicationCreate`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `dryRun` | `boolean` | no | Describe the change without applying it: returns an ExecutionPlan and changes nothing. Omitted or false applies the change. |
| `folder` | `string` | yes |  |
| `id` | `string (uuid)` | yes |  |
| `members` | `string or null` | no |  |
| `mode` | `string or null` | no |  |
| `name` | `string` | yes |  |
| `peer` | `string` | no | Optional. Run this tool on a remote system over the mesh — universal peer-dispatch. Accepts the peer's machine_id (peer_id), hostname/display name, or LAN address (any of the three). Prefer the stable machine_id — the display name is mutable and can duplicate, in which case a name/addr selector is rejected as ambiguous and you must use the machine_id. Omit to run on the local host. |
| `provider` | `string` | yes |  |
| `routes` | `Route[]` | no | Reachable path(s), tried in order. Repeatable: `--route kind=url` or a JSON object. e.g. `--route lan=http://10.0.0.5:8989`. |
| `source` | `string or null` | no |  |

### Output (`object or ExecutionPlan`)

| Field | Type | Required | Description |
|---|---|---|---|
| `changes` | `PlannedChange[]` | no | The changes this verb would make. **Empty means "this verb has not implemented plan detail yet"**, NOT "nothing would change" — those are very different claims and a UI must not present the first as the second. `detailed` disambiguates them. |
| `confirmation` | `any` | no |  |
| `detailed` | `boolean` | no | Whether `changes` is a real enumeration. False = the generic gate response; the verb refused nothing, it simply cannot yet describe itself. |
| `dryRun` | `boolean` | no | Always `true`. Nothing was changed. |
| `endpoint` | `StorageReplicationEntry` | no |  |
| `expiresAtMs` | `integer or null` | no | Unix milliseconds after which `activities.patch` answers `plan_expired`. |
| `howToExecute` | `string` | no | How to actually apply it. |
| `inputs` | `any` | no |  |
| `planId` | `string or null` | no | Pass to `activities.patch` to run exactly this plan. Absent when the plan was not recorded, e.g. on a nested call. |
| `reaches` | `string[]` | no | The api-surface ops applying the plan may call. |
| `refusals` | `PlanRefusal[]` | no |  |
| `replay` | `JsonAny or null` | no | The exact args `activities.patch` replays, for a verb that pins what it planned instead of deciding again. Absent means the call's own args. |
| `risk` | `any` | no |  |
| `summary` | `string` | no | One-line human summary of the intent. |
| `tool` | `string` | no | Canonical `<domain>.<verb>` name of the tool that was planned. |

## `storage.replication.delete`

Remove a registered storage.replication endpoint. Idempotent.

REST: `POST /api/v1/storage.replication.delete` (`storageReplicationDelete`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `dryRun` | `boolean` | no | Describe the change without applying it: returns an ExecutionPlan and changes nothing. Omitted or false applies the change. |
| `name` | `string` | yes |  |
| `peer` | `string` | no | Optional. Run this tool on a remote system over the mesh — universal peer-dispatch. Accepts the peer's machine_id (peer_id), hostname/display name, or LAN address (any of the three). Prefer the stable machine_id — the display name is mutable and can duplicate, in which case a name/addr selector is rejected as ambiguous and you must use the machine_id. Omit to run on the local host. |

### Output (`object or ExecutionPlan`)

| Field | Type | Required | Description |
|---|---|---|---|
| `changed` | `boolean` | no |  |
| `changes` | `PlannedChange[]` | no | The changes this verb would make. **Empty means "this verb has not implemented plan detail yet"**, NOT "nothing would change" — those are very different claims and a UI must not present the first as the second. `detailed` disambiguates them. |
| `confirmation` | `any` | no |  |
| `detailed` | `boolean` | no | Whether `changes` is a real enumeration. False = the generic gate response; the verb refused nothing, it simply cannot yet describe itself. |
| `dryRun` | `boolean` | no | Always `true`. Nothing was changed. |
| `expiresAtMs` | `integer or null` | no | Unix milliseconds after which `activities.patch` answers `plan_expired`. |
| `howToExecute` | `string` | no | How to actually apply it. |
| `inputs` | `any` | no |  |
| `name` | `string` | no |  |
| `planId` | `string or null` | no | Pass to `activities.patch` to run exactly this plan. Absent when the plan was not recorded, e.g. on a nested call. |
| `reaches` | `string[]` | no | The api-surface ops applying the plan may call. |
| `refusals` | `PlanRefusal[]` | no |  |
| `replay` | `JsonAny or null` | no | The exact args `activities.patch` replays, for a verb that pins what it planned instead of deciding again. Absent means the call's own args. |
| `risk` | `any` | no |  |
| `summary` | `string` | no | One-line human summary of the intent. |
| `tool` | `string` | no | Canonical `<domain>.<verb>` name of the tool that was planned. |

## `storage.replication.detail`

Detail for one replication relationship, folding in its observed [`ReplicationStatus`](storage::ReplicationStatus) with per-member mode, connection, state and errors, resolved host-local on read.

REST: `POST /api/v1/storage.replication.detail` (`storageReplicationDetail`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `name` | `string` | yes | The relationship's role label (the `replications` PK). |
| `peer` | `string` | no | Optional. Run this tool on a remote system over the mesh — universal peer-dispatch. Accepts the peer's machine_id (peer_id), hostname/display name, or LAN address (any of the three). Prefer the stable machine_id — the display name is mutable and can duplicate, in which case a name/addr selector is rejected as ambiguous and you must use the machine_id. Omit to run on the local host. |

### Output (`object`)

| Field | Type | Required | Description |
|---|---|---|---|
| `relationship` | `any` | yes |  |
| `status` | `ReplicationStatus or null` | no | Observed sync health with per-member detail, resolved on read. `None` = unknown (no provider registered, or the relationship's provider has no adapter loaded). |

## `storage.replication.list`

List registered storage.replication endpoints.

REST: `POST /api/v1/storage.replication.list` (`storageReplicationList`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `cursor` | `string or null` | no | Opaque cursor from a previous page's `nextCursor`. Omit for the first page. |
| `limit` | `integer or null` | no | Max endpoints to return this page (clamped to [1, 200]; default 50). |
| `peer` | `string` | no | Optional. Run this tool on a remote system over the mesh — universal peer-dispatch. Accepts the peer's machine_id (peer_id), hostname/display name, or LAN address (any of the three). Prefer the stable machine_id — the display name is mutable and can duplicate, in which case a name/addr selector is rejected as ambiguous and you must use the machine_id. Omit to run on the local host. |

### Output (`object`)

| Field | Type | Required | Description |
|---|---|---|---|
| `endpoints` | `StorageReplicationEntry[]` | no |  |
| `nextCursor` | `string or null` | no | Opaque cursor for the next page, or absent on the last page. |
| `total` | `integer or null` | no | Total endpoints across all pages. |

## `storage.replication.overview`

Every replication pair for the fleet or one system: its engine, folder and where each copy lives. A pair whose sync state no adapter reports is attention.

REST: `POST /api/v1/storage.replication.overview` (`storageReplicationOverview`)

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
| `pairs` | `ReplicationPair[]` | yes |  |
| `scopes` | `ScopeOption[]` | yes |  |
| `title` | `Segment[]` | yes |  |

## `storage.replication.reconcile`

Put the provider in the relationship's declared mode: set each member's mode, share the folder with every member and connect them. `dryRun` returns the audit findings reconcile would fix without changing anything.

REST: `POST /api/v1/storage.replication.reconcile` (`storageReplicationReconcile`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `name` | `string` | yes | The relationship's role label (the `replications` PK). |
| `peer` | `string` | no | Optional. Run this tool on a remote system over the mesh — universal peer-dispatch. Accepts the peer's machine_id (peer_id), hostname/display name, or LAN address (any of the three). Prefer the stable machine_id — the display name is mutable and can duplicate, in which case a name/addr selector is rejected as ambiguous and you must use the machine_id. Omit to run on the local host. |

### Output (`object`)

| Field | Type | Required | Description |
|---|---|---|---|
| `audit` | `any` | yes |  |
| `change` | `ReplicationChange or null` | no | What the provider changed. Absent on a dry run. |

## `storage.replication.repair`

Apply one repair to a replicated folder on every member: `rescan`, `clear_errors` (retry and clear pull errors) or `recreate_path` (create a missing folder path). Returns the change and the audit afterwards. `dryRun` returns the current audit without changing anything.

REST: `POST /api/v1/storage.replication.repair` (`storageReplicationRepair`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `action` | `StorageReplicationRepairAction` | yes | `rescan` rescans the folder on every member; `clear_errors` retries failed pulls and clears the errors list; `recreate_path` creates the folder path where it is missing. One of: `rescan`, `clear_errors`, `recreate_path`. |
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `name` | `string` | yes | The relationship's role label (the `replications` PK). |
| `peer` | `string` | no | Optional. Run this tool on a remote system over the mesh — universal peer-dispatch. Accepts the peer's machine_id (peer_id), hostname/display name, or LAN address (any of the three). Prefer the stable machine_id — the display name is mutable and can duplicate, in which case a name/addr selector is rejected as ambiguous and you must use the machine_id. Omit to run on the local host. |

### Output (`object`)

| Field | Type | Required | Description |
|---|---|---|---|
| `audit` | `any` | yes |  |
| `change` | `ReplicationChange or null` | no | What the provider changed. Absent on a dry run. |

## `storage.replication.update`

Modify an existing storage.replication endpoint. PATCH semantics — must already exist.

REST: `POST /api/v1/storage.replication.update` (`storageReplicationUpdate`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `dryRun` | `boolean` | no | Describe the change without applying it: returns an ExecutionPlan and changes nothing. Omitted or false applies the change. |
| `enabled` | `boolean or null` | no |  |
| `folder` | `string or null` | no |  |
| `id` | `string or null` | no |  |
| `members` | `string or null` | no |  |
| `mode` | `string or null` | no |  |
| `name` | `string` | no |  |
| `peer` | `string` | no | Optional. Run this tool on a remote system over the mesh — universal peer-dispatch. Accepts the peer's machine_id (peer_id), hostname/display name, or LAN address (any of the three). Prefer the stable machine_id — the display name is mutable and can duplicate, in which case a name/addr selector is rejected as ambiguous and you must use the machine_id. Omit to run on the local host. |
| `provider` | `string or null` | no |  |
| `routes` | `Route[]` | no | Replace the reachable-path set. Repeatable: `--route kind=url` or a JSON object. Omit to leave routes unchanged. |
| `source` | `string or null` | no |  |

### Output (`object or ExecutionPlan`)

| Field | Type | Required | Description |
|---|---|---|---|
| `applied` | `string[]` | no |  |
| `changes` | `PlannedChange[]` | no | The changes this verb would make. **Empty means "this verb has not implemented plan detail yet"**, NOT "nothing would change" — those are very different claims and a UI must not present the first as the second. `detailed` disambiguates them. |
| `confirmation` | `any` | no |  |
| `detailed` | `boolean` | no | Whether `changes` is a real enumeration. False = the generic gate response; the verb refused nothing, it simply cannot yet describe itself. |
| `dryRun` | `boolean` | no | Always `true`. Nothing was changed. |
| `endpoint` | `StorageReplicationEntry` | no |  |
| `expiresAtMs` | `integer or null` | no | Unix milliseconds after which `activities.patch` answers `plan_expired`. |
| `howToExecute` | `string` | no | How to actually apply it. |
| `inputs` | `any` | no |  |
| `planId` | `string or null` | no | Pass to `activities.patch` to run exactly this plan. Absent when the plan was not recorded, e.g. on a nested call. |
| `reaches` | `string[]` | no | The api-surface ops applying the plan may call. |
| `refusals` | `PlanRefusal[]` | no |  |
| `replay` | `JsonAny or null` | no | The exact args `activities.patch` replays, for a verb that pins what it planned instead of deciding again. Absent means the call's own args. |
| `risk` | `any` | no |  |
| `summary` | `string` | no | One-line human summary of the intent. |
| `tool` | `string` | no | Canonical `<domain>.<verb>` name of the tool that was planned. |
