# meshes

This mesh or a mesh linked to it. Each keeps its own CA, roster, raft group and admins; a link only carries scoped, signed grants each way.

## Operations

### `meshes_list`

List meshes: paged, searchable, filterable and sortable.

| Method | Path | Operation | Needs |
|---|---|---|---|
| `GET` | `/v1/meshes` | `meshes_list` | — |

#### Parameters

| Name | In | Type | Required | Description |
|---|---|---|---|---|
| `cursor` | query | `string or null` | no | Cursor from the previous page's `nextCursor`; omit for the first page. |
| `limit` | query | `integer or null` | no | Rows per page, 1 to 200; 50 when omitted. |
| `q` | query | `string or null` | no | Server-side search text. |
| `filter` | query | `object` | no | Which meshes a list returns. |
| `sort` | query | `Sort_for_MeshSortKey or null` | no |  |
| `watch` | query | `boolean` | no |  |

#### Response 200 (`Page_for_MeshView`)

| Field | Type | Required | Description |
|---|---|---|---|
| `findings` | `Finding[]` | no | Findings about the collection as a whole, such as a provider that could not be read; per-item findings stay on each item. |
| `items` | `MeshView[]` | yes | Rows for this page (already limited to the effective page size). |
| `nextCursor` | `string or null` | no | Opaque cursor for the next page, or `None` if this is the last page. |
| `total` | `integer or null` | no | Total number of rows across all pages, when cheap to compute (in-memory lists). `None` when the source can't count without scanning. |

#### Errors

| Status | Description | Type |
|---|---|---|
| `101` | With `watch=true`, a WebSocket; each text message is one of these frames. Close code 4401 means the session is no longer valid: sign in again. | `Change_for_MeshView` |
| `4XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |
| `5XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |

### `meshes_create`

Create meshes; `dryRun` returns the plan.

| Method | Path | Operation | Needs |
|---|---|---|---|
| `POST` | `/v1/meshes` | `meshes_create` | step-up |

#### Parameters

| Name | In | Type | Required | Description |
|---|---|---|---|---|
| `dryRun` | query | `boolean` | no |  |

#### Request (`MeshLinkDraft`)

| Field | Type | Required | Description |
|---|---|---|---|
| `token` | `string` | yes | A one-time token from the other mesh's `meshes/{id}/invite`. |

#### Response 200 (`Mutation_for_MeshView`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `MeshView` | no | This mesh or a mesh linked to it. Each keeps its own CA, roster, raft group and admins; a link only carries scoped, signed grants each way. |

#### Errors

| Status | Description | Type |
|---|---|---|
| `4XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |
| `5XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |

### `meshes_bulk_patch`

Plan a PATCH of every meshes a filter matches, then apply the plan by `planId`.

| Method | Path | Operation | Needs |
|---|---|---|---|
| `PATCH` | `/v1/meshes` | `meshes_bulk_patch` | step-up |

#### Parameters

| Name | In | Type | Required | Description |
|---|---|---|---|---|
| `dryRun` | query | `boolean` | no |  |

#### Request (`BulkPatchArgs_for_MeshFilterArgs_and_MeshLinkChanges_changes`)

| Field | Type | Required | Description |
|---|---|---|---|
| `changes` | `MeshLinkChanges or null` | no | The fields to set on every matched row; needed to plan. |
| `filter` | `BulkFilter_for_MeshFilterArgs` | no | Which rows a bulk PATCH matches: the resource's typed filter, or every row with `all`. |
| `maxConcurrent` | `integer or null` | no | The most rows patched at once; 8 when omitted, and never more than 8. |
| `planId` | `string or null` | no | Apply this plan; the filter and changes are taken from it. |

#### Response 200 (`Mutation_for_BulkResult_for_MeshView`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `BulkResult_for_MeshView` | no | The result of applying a bulk PATCH plan: every frozen row, in the order it ran. |

#### Errors

| Status | Description | Type |
|---|---|---|
| `4XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |
| `5XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |

### `meshes_get`

Read meshes.

| Method | Path | Operation | Needs |
|---|---|---|---|
| `GET` | `/v1/meshes/{id}` | `meshes_get` | — |

#### Parameters

| Name | In | Type | Required | Description |
|---|---|---|---|---|
| `id` | path | `string` | yes |  |
| `watch` | query | `boolean` | no |  |

#### Response 200 (`MeshView`)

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

#### Errors

| Status | Description | Type |
|---|---|---|
| `101` | With `watch=true`, a WebSocket; each text message is one of these frames. Close code 4401 means the session is no longer valid: sign in again. | `Change_for_MeshView` |
| `4XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |
| `5XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |

### `meshes_patch`

Set fields of meshes; `dryRun` returns the plan.

| Method | Path | Operation | Needs |
|---|---|---|---|
| `PATCH` | `/v1/meshes/{id}` | `meshes_patch` | step-up |

#### Parameters

| Name | In | Type | Required | Description |
|---|---|---|---|---|
| `id` | path | `string` | yes |  |
| `dryRun` | query | `boolean` | no |  |

#### Request (`PatchArgs_for_MeshKey_and_MeshLinkChanges_changes`)

| Field | Type | Required | Description |
|---|---|---|---|
| `approve` | `boolean or null` | no | `true` approves the link and signs this mesh's grant; read-only scopes when `granted` is absent. |
| `granted` | `array or null` | no | Repeatable `verb:resource`, e.g. `read:workloads`. |

#### Response 200 (`Mutation_for_MeshView`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `MeshView` | no | This mesh or a mesh linked to it. Each keeps its own CA, roster, raft group and admins; a link only carries scoped, signed grants each way. |

#### Errors

| Status | Description | Type |
|---|---|---|
| `4XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |
| `5XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |

### `meshes_delete`

Delete meshes; `dryRun` returns the plan.

| Method | Path | Operation | Needs |
|---|---|---|---|
| `DELETE` | `/v1/meshes/{id}` | `meshes_delete` | step-up |

#### Parameters

| Name | In | Type | Required | Description |
|---|---|---|---|---|
| `id` | path | `string` | yes |  |
| `dryRun` | query | `boolean` | no |  |

#### Response 200 (`Mutation_for_MeshView`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `MeshView` | no | This mesh or a mesh linked to it. Each keeps its own CA, roster, raft group and admins; a link only carries scoped, signed grants each way. |

#### Errors

| Status | Description | Type |
|---|---|---|
| `4XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |
| `5XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |

### `meshes_grants_list`

List the grants of one of meshes by `id`, paged.

| Method | Path | Operation | Needs |
|---|---|---|---|
| `GET` | `/v1/meshes/{id}/grants` | `meshes_grants_list` | — |

#### Parameters

| Name | In | Type | Required | Description |
|---|---|---|---|---|
| `id` | path | `string` | yes |  |
| `cursor` | query | `string or null` | no | Cursor from the previous page's `nextCursor`; omit for the first page. |
| `limit` | query | `integer or null` | no | Rows per page, 1 to 200; 50 when omitted. |

#### Response 200 (`Page_for_GrantView`)

| Field | Type | Required | Description |
|---|---|---|---|
| `findings` | `Finding[]` | no | Findings about the collection as a whole, such as a provider that could not be read; per-item findings stay on each item. |
| `items` | `GrantView[]` | yes | Rows for this page (already limited to the effective page size). |
| `nextCursor` | `string or null` | no | Opaque cursor for the next page, or `None` if this is the last page. |
| `total` | `integer or null` | no | Total number of rows across all pages, when cheap to compute (in-memory lists). `None` when the source can't count without scanning. |

#### Errors

| Status | Description | Type |
|---|---|---|
| `4XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |
| `5XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |

### `meshes_invite_create`

Record one of the invite of meshes by `id`.

| Method | Path | Operation | Needs |
|---|---|---|---|
| `POST` | `/v1/meshes/{id}/invite` | `meshes_invite_create` | step-up |

#### Parameters

| Name | In | Type | Required | Description |
|---|---|---|---|---|
| `id` | path | `string` | yes |  |
| `dryRun` | query | `boolean` | no |  |

#### Request (`PostArgs_for_MeshKey_and_InviteArgs`)

| Field | Type | Required | Description |
|---|---|---|---|
| `expectedCaFp` | `string or null` | no | The other mesh's CA fingerprint, from its `meshes` link code. The invite opens only to that CA. |
| `id` | `string` | yes |  |
| `revoke` | `string or null` | no | Revoke the unredeemed invite with this nonce instead of making one. |
| `routes` | `string[]` | no |  |

#### Response 200 (`Mutation_for_InviteToken`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `InviteToken` | no | A one-time link invite. Hand it to an admin of the other mesh. |

#### Errors

| Status | Description | Type |
|---|---|---|
| `4XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |
| `5XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |

## Types

### `BulkFilter_for_MeshFilterArgs`

Which rows a bulk PATCH matches: the resource's typed filter, or every row with `all`.

| Field | Type | Required | Description |
|---|---|---|---|
| `all` | `boolean` | no | Match every row; required when no filter field is set. |
| `state` | `LinkState or null` | no | One of: `local`, `awaiting_local`, `awaiting_remote`, `active`, `revoked`. |

### `BulkResult_for_MeshView`

The result of applying a bulk PATCH plan: every frozen row, in the order it ran.

| Field | Type | Required | Description |
|---|---|---|---|
| `items` | `BulkItem_for_MeshView[]` | yes |  |

### `ExecutionPlan`

What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes.

| Field | Type | Required | Description |
|---|---|---|---|
| `changes` | `PlannedChange[]` | no | The changes this verb would make. **Empty means "this verb has not implemented plan detail yet"**, NOT "nothing would change" — those are very different claims and a UI must not present the first as the second. `detailed` disambiguates them. |
| `confirmation` | `Confirmation` | no | What the operator must do before `activities.patch` runs the plan. |
| `detailed` | `boolean` | yes | Whether `changes` is a real enumeration. False = the generic gate response; the verb refused nothing, it simply cannot yet describe itself. |
| `dryRun` | `boolean` | yes | Always `true`. Nothing was changed. |
| `expiresAt` | `Timestamp or null` | no | When `activities.patch` starts answering `plan_expired`. |
| `howToExecute` | `string` | yes | How to actually apply it. |
| `inputs` | `JsonAny` | yes | The arguments as received, echoed so an operator can confirm the inputs before opting in, with every secret-shaped field redacted (the key is kept, the value replaced — see [`ExecutionPlan::generic`]). Free-form by nature — it is whatever this verb's Args are — which is what `JsonAny` is for. |
| `planId` | `string or null` | no | Pass to `activities.patch` to run exactly this plan. Absent when the plan was not recorded, e.g. on a nested call. |
| `reaches` | `string[]` | no | The api-surface ops applying the plan may call. |
| `refusals` | `PlanRefusal[]` | no |  |
| `replay` | `JsonAny or null` | no | The exact args `activities.patch` replays, for a verb that pins what it planned instead of deciding again. Absent means the call's own args. |
| `revision` | `string or null` | no | Fingerprint of the target's settable fields when it was planned; applying the plan refuses if they changed since. |
| `risk` | `Risk` | no | Ordered `Low < Medium < High`. Only `High` is ever declared explicitly; derivation never produces it. One of: `low`, `medium`, `high`. |
| `summary` | `string` | yes | One-line human summary of the intent. |
| `tool` | `string` | yes | Canonical `<domain>.<verb>` name of the tool that was planned. |

### `Finding`

One diagnosed condition, deduplicated by `(source, kind, subject)`. Stored as an alert that resolves in place once the condition clears.

| Field | Type | Required | Description |
|---|---|---|---|
| `cause` | `string` | yes |  |
| `detail` | `string` | no |  |
| `kind` | `FindingKind` | yes | What is wrong; one of the kinds its source declared. |
| `remediation` | `Remediation[]` | no | The ways out. An automatic one is applied by planning its tool and applying the plan with `activities.patch`. |
| `severity` | `DiagnosticSeverity` | yes | How serious a [`Finding`] is. Ordered least→most severe. One of: `ok`, `info`, `warn`, `crit`. |
| `source` | `string` | no |  |
| `subject` | `string` | yes |  |

### `GrantScope`

One scope of a grant: a verb on a resource, written `verb:resource`.

| Field | Type | Required | Description |
|---|---|---|---|
| `resource` | `Grantable` | yes | A resource another mesh may be granted. Sign-in, credentials, secrets, tier and repair have no variant, so they can never be granted. One of: `workloads`, `titles`, `shares`, `systems`, `backups`. |
| `verb` | `GrantVerb` | yes | What a grant allows: `read` lists, gets and watches; `use` mounts or consumes; `call` runs writes on the home mesh. One of: `read`, `use`, `call`. |

### `GrantView`

A scoped grant on a link: who granted it, to whom, and what.

| Field | Type | Required | Description |
|---|---|---|---|
| `grantee` | `string` | yes |  |
| `grantor` | `string` | yes |  |
| `issuedAt` | `Timestamp` | yes | UTC instant as an RFC 3339 string. |
| `scopes` | `GrantScope[]` | yes |  |

### `InviteToken`

A one-time link invite. Hand it to an admin of the other mesh.

| Field | Type | Required | Description |
|---|---|---|---|
| `expiresAt` | `Timestamp or null` | no | Absent on a revoked invite. |
| `nonce` | `string` | yes |  |
| `revoked` | `boolean` | yes |  |
| `token` | `string` | yes |  |

### `MeshLinkChanges`

Approve a link, or change the scopes granted to the other mesh.

| Field | Type | Required | Description |
|---|---|---|---|
| `approve` | `boolean or null` | no | `true` approves the link and signs this mesh's grant; read-only scopes when `granted` is absent. |
| `granted` | `array or null` | no | Repeatable `verb:resource`, e.g. `read:workloads`. |

## Example

```sh
curl -H "Authorization: Bearer $ORCA_TOKEN" "$ORCA_URL/v1/meshes"
```
