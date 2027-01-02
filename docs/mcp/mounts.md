# mounts

## `mounts_bulk_patch`

Plan a PATCH of every mounts a filter matches, then apply the plan by `planId`.

REST: `PATCH /v1/mounts` (`mounts_bulk_patch`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `changes` | `MountChanges or null` | no | The fields to set on every matched row; needed to plan. |
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `filter` | `BulkFilter_for_MountFilter` | no | Which rows a bulk PATCH matches: the resource's typed filter, or every row with `all`. |
| `maxConcurrent` | `integer or null` | no | The most rows patched at once; 8 when omitted, and never more than 8. |
| `planId` | `string or null` | no | Apply this plan; the filter and changes are taken from it. |

### Output (`Mutation_for_BulkResult_for_MountItem`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `BulkResult_for_MountItem` | no | The result of applying a bulk PATCH plan: every frozen row, in the order it ran. |

## `mounts_create`

Create mounts; `dryRun` returns the plan.

REST: `POST /v1/mounts` (`mounts_create`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `force` | `boolean` | no | Allow a second mount at a target the system already mounts. |
| `guest` | `string or null` | no |  |
| `host` | `string or null` | no | The system to mount on; this one when omitted. |
| `name` | `string` | yes |  |
| `remountPolicy` | `RemountPolicy or null` | no |  |
| `shareId` | `string` | yes |  |
| `target` | `string` | yes |  |

### Output (`Mutation_for_MountItem`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `MountItem` | no | A mount: a share placed at a target path on a system. Desired is what is declared; observed is what the owning system last saw. |

## `mounts_delete`

Delete mounts; `dryRun` returns the plan.

REST: `DELETE /v1/mounts/{id}` (`mounts_delete`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `id` | `string` | yes |  |

### Output (`Mutation_for_MountItem`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `MountItem` | no | A mount: a share placed at a target path on a system. Desired is what is declared; observed is what the owning system last saw. |

## `mounts_get`

Read mounts.

REST: `GET /v1/mounts/{id}` (`mounts_get`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `id` | `string` | yes |  |

### Output (`MountItem`)

| Field | Type | Required | Description |
|---|---|---|---|
| `activeOptions` | `string or null` | no |  |
| `activeRoute` | `string or null` | no |  |
| `enabled` | `boolean` | yes | Desired: the mount should be present. |
| `guest` | `string or null` | no |  |
| `health` | `Health` | yes | The health carried by every resource: its state and its findings. |
| `host` | `string` | yes |  |
| `id` | `string` | yes |  |
| `name` | `string` | yes |  |
| `observed` | `MountHealth` | yes | Observed liveness; `unknown` when another system owns it. One of: `ok`, `stale`, `missing`, `timeout`, `error`, `write_denied`, `unknown`. |
| `remountPolicy` | `RemountPolicy or null` | no |  |
| `shareId` | `string` | yes |  |
| `shareName` | `string or null` | no |  |
| `target` | `string` | yes |  |

## `mounts_list`

List mounts: paged, searchable, filterable and sortable.

REST: `GET /v1/mounts` (`mounts_list`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `cursor` | `string or null` | no | Cursor from the previous page's `nextCursor`; omit for the first page. |
| `filter` | `MountFilter` | no | The resource's typed filter. |
| `limit` | `integer or null` | no | Rows per page, 1 to 200; 50 when omitted. |
| `q` | `string or null` | no | Server-side search text. |
| `sort` | `Sort_for_MountSortKey or null` | no |  |

### Output (`Page_for_MountItem`)

| Field | Type | Required | Description |
|---|---|---|---|
| `findings` | `Finding[]` | no | Findings about the collection as a whole, such as a provider that could not be read; per-item findings stay on each item. |
| `items` | `MountItem[]` | yes | Rows for this page (already limited to the effective page size). |
| `nextCursor` | `string or null` | no | Opaque cursor for the next page, or `None` if this is the last page. |
| `total` | `integer or null` | no | Total number of rows across all pages, when cheap to compute (in-memory lists). `None` when the source can't count without scanning. |

## `mounts_patch`

Set fields of mounts; `dryRun` returns the plan.

REST: `PATCH /v1/mounts/{id}` (`mounts_patch`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `enabled` | `boolean or null` | no |  |
| `guest` | `string or null` | no | An empty value removes it. |
| `id` | `string` | yes |  |
| `remountPolicy` | `RemountPolicy or null` | no |  |
| `shareId` | `string or null` | no |  |
| `target` | `string or null` | no |  |

### Output (`Mutation_for_MountItem`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `MountItem` | no | A mount: a share placed at a target path on a system. Desired is what is declared; observed is what the owning system last saw. |

## `mounts_remount_create`

Record one of the remount of mounts by `id`.

REST: `POST /v1/mounts/{id}/remount` (`mounts_remount_create`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `id` | `string` | yes |  |

### Output (`Mutation_for_RecoverOutcome`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `RecoverOutcome` | no | Outcome of a [`StorageBackend::recover_stale`] sweep: a stale-mount health-probe → force-release → remount → re-probe cycle, plus recovery of declared-but-absent mounts. The reconciler logs this and continues its own recovery (e.g. a hypervisor lifecycle restart) regardless of the result. Domain-owned so consumers (proxmox's wedge recovery) depend only on the `storage` domain, never on a concrete network-share backend. |
