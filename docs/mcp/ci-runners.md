# ci-runners

## `ci-runners_delete`

Delete ci-runners; `dryRun` returns the plan.

REST: `DELETE /v1/ci-runners/{id}` (`ci-runners_delete`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `id` | `string` | yes |  |

### Output (`Mutation_for_CiRunnerWorkload`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `CiRunnerWorkload` | no | An act_runner declared as a rootless Podman workload. Jobs run in a nested rootless Podman inside the container; the host socket is never mounted and the cache lives on one declared path under a budget that the disk guard prunes. |

## `ci-runners_get`

Read ci-runners.

REST: `GET /v1/ci-runners/{id}` (`ci-runners_get`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `id` | `string` | yes |  |

### Output (`CiRunnerWorkload`)

| Field | Type | Required | Description |
|---|---|---|---|
| `cacheBudgetGb` | `integer (uint64)` | yes |  |
| `cacheRoot` | `string` | yes | Absolute cache path, bind-mounted as the runner's cache and work root. |
| `extraMounts` | `string[]` | no |  |
| `host` | `string` | yes |  |
| `id` | `string` | yes |  |
| `image` | `string or null` | no |  |
| `labels` | `string[]` | no |  |
| `privileged` | `boolean` | no |  |
| `rootJustification` | `string or null` | no | Required when `runAs` is root; names why root is unavoidable. |
| `runAs` | `string` | yes | Unprivileged host account that owns the rootless Podman store. |

## `ci-runners_list`

List ci-runners: paged, searchable, filterable and sortable.

REST: `GET /v1/ci-runners` (`ci-runners_list`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `cursor` | `string or null` | no | Cursor from the previous page's `nextCursor`; omit for the first page. |
| `filter` | `CiRunnerFilter` | no | The resource's typed filter. |
| `limit` | `integer or null` | no | Rows per page, 1 to 200; 50 when omitted. |
| `q` | `string or null` | no | Server-side search text. |
| `sort` | `Sort_for_CiRunnerSortKey or null` | no |  |

### Output (`Page_for_CiRunnerWorkload`)

| Field | Type | Required | Description |
|---|---|---|---|
| `findings` | `Finding[]` | no | Findings about the collection as a whole, such as a provider that could not be read; per-item findings stay on each item. |
| `items` | `CiRunnerWorkload[]` | yes | Rows for this page (already limited to the effective page size). |
| `nextCursor` | `string or null` | no | Opaque cursor for the next page, or `None` if this is the last page. |
| `total` | `integer or null` | no | Total number of rows across all pages, when cheap to compute (in-memory lists). `None` when the source can't count without scanning. |

## `ci-runners_migrate_create`

Record one of the migrate of ci-runners by `id`.

REST: `POST /v1/ci-runners/{id}/migrate` (`ci-runners_migrate_create`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `id` | `string` | yes |  |

### Output (`Mutation_for_CiRunnerWorkload`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `CiRunnerWorkload` | no | An act_runner declared as a rootless Podman workload. Jobs run in a nested rootless Podman inside the container; the host socket is never mounted and the cache lives on one declared path under a budget that the disk guard prunes. |

## `ci-runners_upsert`

Create or replace ci-runners by its natural key; `dryRun` returns the plan.

REST: `PUT /v1/ci-runners` (`ci-runners_upsert`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `cacheBudgetGb` | `integer (uint64)` | yes |  |
| `cacheRoot` | `string` | yes | Absolute cache path, bind-mounted as the runner's cache and work root. |
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `extraMounts` | `string[]` | no |  |
| `host` | `string` | yes |  |
| `id` | `string` | yes |  |
| `image` | `string or null` | no |  |
| `labels` | `string[]` | no |  |
| `privileged` | `boolean` | no |  |
| `rootJustification` | `string or null` | no | Required when `runAs` is root; names why root is unavoidable. |
| `runAs` | `string` | yes | Unprivileged host account that owns the rootless Podman store. |

### Output (`Mutation_for_CiRunnerWorkload`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `CiRunnerWorkload` | no | An act_runner declared as a rootless Podman workload. Jobs run in a nested rootless Podman inside the container; the host socket is never mounted and the cache lives on one declared path under a budget that the disk guard prunes. |
