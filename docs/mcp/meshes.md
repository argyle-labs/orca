# meshes

## `meshes_bulk_patch`

Plan a PATCH of every meshes a filter matches, then apply the plan by `planId`.

REST: `PATCH /v1/meshes` (`meshes_bulk_patch`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `changes` | `MeshLinkChanges or null` | no | The fields to set on every matched row; needed to plan. |
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `filter` | `BulkFilter_for_MeshFilterArgs` | no | Which rows a bulk PATCH matches: the resource's typed filter, or every row with `all`. |
| `maxConcurrent` | `integer or null` | no | The most rows patched at once; 8 when omitted, and never more than 8. |
| `planId` | `string or null` | no | Apply this plan; the filter and changes are taken from it. |

### Output (`Mutation_for_BulkResult_for_MeshView`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `BulkResult_for_MeshView` | no | The result of applying a bulk PATCH plan: every frozen row, in the order it ran. |

## `meshes_create`

Create meshes; `dryRun` returns the plan.

REST: `POST /v1/meshes` (`meshes_create`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `token` | `string` | yes | A one-time token from the other mesh's `meshes/{id}/invite`. |

### Output (`Mutation_for_MeshView`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `MeshView` | no | This mesh or a mesh linked to it. Each keeps its own CA, roster, raft group and admins; a link only carries scoped, signed grants each way. |

## `meshes_delete`

Delete meshes; `dryRun` returns the plan.

REST: `DELETE /v1/meshes/{id}` (`meshes_delete`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `id` | `string` | yes |  |

### Output (`Mutation_for_MeshView`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `MeshView` | no | This mesh or a mesh linked to it. Each keeps its own CA, roster, raft group and admins; a link only carries scoped, signed grants each way. |

## `meshes_get`

Read meshes.

REST: `GET /v1/meshes/{id}` (`meshes_get`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `id` | `string` | yes |  |

### Output (`MeshView`)

| Field | Type | Required | Description |
|---|---|---|---|
| `caFp` | `string` | yes |  |
| `granted` | `GrantScope[]` | yes | What the other mesh may do here. |
| `health` | `LinkHealth` | yes | Whether a linked mesh answers over its federation routes. One of: `ok`, `pending`, `down`. |
| `id` | `string` | yes |  |
| `linkId` | `string or null` | no |  |
| `name` | `string` | yes |  |
| `received` | `GrantScope[]` | yes | What this mesh may do on the other mesh. |
| `state` | `LinkState` | yes | Where a link stands. `local`: this mesh. `awaiting_local`: an admin here has not approved it. `awaiting_remote`: the other mesh has not approved it. `active`: both sides signed. `revoked`: either side revoked it. One of: `local`, `awaiting_local`, `awaiting_remote`, `active`, `revoked`. |

## `meshes_grants_list`

List the grants of one of meshes by `id`, paged.

REST: `GET /v1/meshes/{id}/grants` (`meshes_grants_list`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `cursor` | `string or null` | no | Cursor from the previous page's `nextCursor`; omit for the first page. |
| `id` | `string` | yes |  |
| `limit` | `integer or null` | no | Rows per page, 1 to 200; 50 when omitted. |

### Output (`Page_for_GrantView`)

| Field | Type | Required | Description |
|---|---|---|---|
| `findings` | `Finding[]` | no | Findings about the collection as a whole, such as a provider that could not be read; per-item findings stay on each item. |
| `items` | `GrantView[]` | yes | Rows for this page (already limited to the effective page size). |
| `nextCursor` | `string or null` | no | Opaque cursor for the next page, or `None` if this is the last page. |
| `total` | `integer or null` | no | Total number of rows across all pages, when cheap to compute (in-memory lists). `None` when the source can't count without scanning. |

## `meshes_invite_create`

Record one of the invite of meshes by `id`.

REST: `POST /v1/meshes/{id}/invite` (`meshes_invite_create`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `expectedCaFp` | `string or null` | no | The other mesh's CA fingerprint, from its `meshes` link code. The invite opens only to that CA. |
| `id` | `string` | yes |  |
| `revoke` | `string or null` | no | Revoke the unredeemed invite with this nonce instead of making one. |
| `routes` | `string[]` | no |  |

### Output (`Mutation_for_InviteToken`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `InviteToken` | no | A one-time link invite. Hand it to an admin of the other mesh. |

## `meshes_list`

List meshes: paged, searchable, filterable and sortable.

REST: `GET /v1/meshes` (`meshes_list`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `cursor` | `string or null` | no | Cursor from the previous page's `nextCursor`; omit for the first page. |
| `filter` | `MeshFilterArgs` | no | The resource's typed filter. |
| `limit` | `integer or null` | no | Rows per page, 1 to 200; 50 when omitted. |
| `q` | `string or null` | no | Server-side search text. |
| `sort` | `Sort_for_MeshSortKey or null` | no |  |

### Output (`Page_for_MeshView`)

| Field | Type | Required | Description |
|---|---|---|---|
| `findings` | `Finding[]` | no | Findings about the collection as a whole, such as a provider that could not be read; per-item findings stay on each item. |
| `items` | `MeshView[]` | yes | Rows for this page (already limited to the effective page size). |
| `nextCursor` | `string or null` | no | Opaque cursor for the next page, or `None` if this is the last page. |
| `total` | `integer or null` | no | Total number of rows across all pages, when cheap to compute (in-memory lists). `None` when the source can't count without scanning. |

## `meshes_patch`

Set fields of meshes; `dryRun` returns the plan.

REST: `PATCH /v1/meshes/{id}` (`meshes_patch`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `approve` | `boolean or null` | no | `true` approves the link and signs this mesh's grant; read-only scopes when `granted` is absent. |
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `granted` | `array or null` | no | Repeatable `verb:resource`, e.g. `read:workloads`. |
| `id` | `string` | yes |  |

### Output (`Mutation_for_MeshView`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `MeshView` | no | This mesh or a mesh linked to it. Each keeps its own CA, roster, raft group and admins; a link only carries scoped, signed grants each way. |
