# storage

## `storage.replication.create`

Register a new storage.replication endpoint. Errors if `name` is already taken.

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `dryRun` | `boolean` | no | Describe the change without applying it: returns an ExecutionPlan and changes nothing. Omitted or false applies the change. |
| `folder` | `string` | yes |  |
| `id` | `string (uuid)` | yes |  |
| `members` | `string or null` | no |  |
| `mode` | `string or null` | no |  |
| `name` | `string` | yes |  |
| `provider` | `string` | yes |  |
| `routes` | `Route[]` | no | Reachable path(s), tried in order. Repeatable: `--route kind=url` or a JSON object. e.g. `--route lan=http://10.0.0.5:8989`. |
| `source` | `string or null` | no |  |

## `storage.replication.delete`

Remove a registered storage.replication endpoint. Idempotent.

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `dryRun` | `boolean` | no | Describe the change without applying it: returns an ExecutionPlan and changes nothing. Omitted or false applies the change. |
| `name` | `string` | yes |  |

## `storage.replication.list`

List registered storage.replication endpoints.

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `cursor` | `string or null` | no | Opaque cursor from a previous page's `nextCursor`. Omit for the first page. |
| `limit` | `integer or null` | no | Max endpoints to return this page (clamped to [1, 200]; default 50). |

## `storage.replication.update`

Modify an existing storage.replication endpoint. PATCH semantics — must already exist.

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
| `provider` | `string or null` | no |  |
| `routes` | `Route[]` | no | Replace the reachable-path set. Repeatable: `--route kind=url` or a JSON object. Omit to leave routes unchanged. |
| `source` | `string or null` | no |  |

## `storage_get`

Read storage.

REST: `GET /v1/storage/{id}` (`storage_get`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `id` | `string (uuid)` | yes |  |

### Output (`StorageItem`)

| Field | Type | Required | Description |
|---|---|---|---|
| `availableBytes` | `integer or null` | no |  |
| `capabilities` | `StorageCapability[]` | yes | One of: `list`, `exports`, `export_write`, `mount`, `unmount`, `usage`, `create`, `remove`, `recover_stale`. |
| `endpoint` | `string` | yes |  |
| `health` | `Health` | yes | The health carried by every resource: its state and its findings. |
| `id` | `string (uuid)` | yes |  |
| `kind` | `StorageKind` | yes | The flavour of storage a backend provides. Deliberately coarse — consumers branch on capability, not kind. Kind exists for display + topology grouping. One of: `network_share`, `disk_storage`, `object`. |
| `name` | `string` | yes |  |
| `totalBytes` | `integer or null` | no |  |
| `usedBytes` | `integer or null` | no |  |
| `volumes` | `Usage[]` | yes | Per-volume capacity, as last observed. |

## `storage_list`

List storage: paged, searchable, filterable and sortable.

REST: `GET /v1/storage` (`storage_list`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `cursor` | `string or null` | no | Cursor from the previous page's `nextCursor`; omit for the first page. |
| `filter` | `StorageFilter` | no | The resource's typed filter. |
| `limit` | `integer or null` | no | Rows per page, 1 to 200; 50 when omitted. |
| `q` | `string or null` | no | Server-side search text. |
| `sort` | `Sort_for_StorageSortKey or null` | no |  |

### Output (`Page_for_StorageItem`)

| Field | Type | Required | Description |
|---|---|---|---|
| `findings` | `Finding[]` | no | Findings about the collection as a whole, such as a provider that could not be read; per-item findings stay on each item. |
| `items` | `StorageItem[]` | yes | Rows for this page (already limited to the effective page size). |
| `nextCursor` | `string or null` | no | Opaque cursor for the next page, or `None` if this is the last page. |
| `total` | `integer or null` | no | Total number of rows across all pages, when cheap to compute (in-memory lists). `None` when the source can't count without scanning. |
