# mounts

A mount: a share placed at a target path on a system. Desired is what is declared; observed is what the owning system last saw.

## Operations

### `mounts_list`

List mounts: paged, searchable, filterable and sortable.

| Method | Path | Operation | Needs |
|---|---|---|---|
| `GET` | `/v1/mounts` | `mounts_list` | — |

#### Parameters

| Name | In | Type | Required | Description |
|---|---|---|---|---|
| `cursor` | query | `string or null` | no | Cursor from the previous page's `nextCursor`; omit for the first page. |
| `limit` | query | `integer or null` | no | Rows per page, 1 to 200; 50 when omitted. |
| `q` | query | `string or null` | no | Server-side search text. |
| `filter` | query | `object` | no | Which mounts a list returns. |
| `sort` | query | `Sort_for_MountSortKey or null` | no |  |
| `watch` | query | `boolean` | no |  |

#### Response 200 (`Page_for_MountItem`)

| Field | Type | Required | Description |
|---|---|---|---|
| `findings` | `Finding[]` | no | Findings about the collection as a whole, such as a provider that could not be read; per-item findings stay on each item. |
| `items` | `MountItem[]` | yes | Rows for this page (already limited to the effective page size). |
| `nextCursor` | `string or null` | no | Opaque cursor for the next page, or `None` if this is the last page. |
| `total` | `integer or null` | no | Total number of rows across all pages, when cheap to compute (in-memory lists). `None` when the source can't count without scanning. |

#### Errors

| Status | Description | Type |
|---|---|---|
| `101` | With `watch=true`, a WebSocket; each text message is one of these frames. Close code 4401 means the session is no longer valid: sign in again. | `Change_for_MountItem` |
| `4XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |
| `5XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |

### `mounts_create`

Create mounts; `dryRun` returns the plan.

| Method | Path | Operation | Needs |
|---|---|---|---|
| `POST` | `/v1/mounts` | `mounts_create` | — |

#### Parameters

| Name | In | Type | Required | Description |
|---|---|---|---|---|
| `dryRun` | query | `boolean` | no |  |

#### Request (`MountDraft`)

| Field | Type | Required | Description |
|---|---|---|---|
| `force` | `boolean` | no | Allow a second mount at a target the system already mounts. |
| `guest` | `string or null` | no |  |
| `host` | `string or null` | no | The system to mount on; this one when omitted. |
| `name` | `string` | yes |  |
| `remountPolicy` | `RemountPolicy or null` | no |  |
| `shareId` | `string` | yes |  |
| `target` | `string` | yes |  |

#### Response 200 (`Mutation_for_MountItem`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `MountItem` | no | A mount: a share placed at a target path on a system. Desired is what is declared; observed is what the owning system last saw. |

#### Errors

| Status | Description | Type |
|---|---|---|
| `4XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |
| `5XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |

### `mounts_bulk_patch`

Plan a PATCH of every mounts a filter matches, then apply the plan by `planId`.

| Method | Path | Operation | Needs |
|---|---|---|---|
| `PATCH` | `/v1/mounts` | `mounts_bulk_patch` | — |

#### Parameters

| Name | In | Type | Required | Description |
|---|---|---|---|---|
| `dryRun` | query | `boolean` | no |  |

#### Request (`BulkPatchArgs_for_MountFilter_and_MountChanges_changes`)

| Field | Type | Required | Description |
|---|---|---|---|
| `changes` | `MountChanges or null` | no | The fields to set on every matched row; needed to plan. |
| `filter` | `BulkFilter_for_MountFilter` | no | Which rows a bulk PATCH matches: the resource's typed filter, or every row with `all`. |
| `maxConcurrent` | `integer or null` | no | The most rows patched at once; 8 when omitted, and never more than 8. |
| `planId` | `string or null` | no | Apply this plan; the filter and changes are taken from it. |

#### Response 200 (`Mutation_for_BulkResult_for_MountItem`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `BulkResult_for_MountItem` | no | The result of applying a bulk PATCH plan: every frozen row, in the order it ran. |

#### Errors

| Status | Description | Type |
|---|---|---|
| `4XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |
| `5XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |

### `mounts_get`

Read mounts.

| Method | Path | Operation | Needs |
|---|---|---|---|
| `GET` | `/v1/mounts/{id}` | `mounts_get` | — |

#### Parameters

| Name | In | Type | Required | Description |
|---|---|---|---|---|
| `id` | path | `string` | yes |  |
| `watch` | query | `boolean` | no |  |

#### Response 200 (`MountItem`)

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

#### Errors

| Status | Description | Type |
|---|---|---|
| `101` | With `watch=true`, a WebSocket; each text message is one of these frames. Close code 4401 means the session is no longer valid: sign in again. | `Change_for_MountItem` |
| `4XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |
| `5XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |

### `mounts_patch`

Set fields of mounts; `dryRun` returns the plan.

| Method | Path | Operation | Needs |
|---|---|---|---|
| `PATCH` | `/v1/mounts/{id}` | `mounts_patch` | — |

#### Parameters

| Name | In | Type | Required | Description |
|---|---|---|---|---|
| `id` | path | `string` | yes |  |
| `dryRun` | query | `boolean` | no |  |

#### Request (`PatchArgs_for_MountKey_and_MountChanges_changes`)

| Field | Type | Required | Description |
|---|---|---|---|
| `enabled` | `boolean or null` | no |  |
| `guest` | `string or null` | no | An empty value removes it. |
| `remountPolicy` | `RemountPolicy or null` | no |  |
| `shareId` | `string or null` | no |  |
| `target` | `string or null` | no |  |

#### Response 200 (`Mutation_for_MountItem`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `MountItem` | no | A mount: a share placed at a target path on a system. Desired is what is declared; observed is what the owning system last saw. |

#### Errors

| Status | Description | Type |
|---|---|---|
| `4XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |
| `5XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |

### `mounts_delete`

Delete mounts; `dryRun` returns the plan.

| Method | Path | Operation | Needs |
|---|---|---|---|
| `DELETE` | `/v1/mounts/{id}` | `mounts_delete` | — |

#### Parameters

| Name | In | Type | Required | Description |
|---|---|---|---|---|
| `id` | path | `string` | yes |  |
| `dryRun` | query | `boolean` | no |  |

#### Response 200 (`Mutation_for_MountItem`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `MountItem` | no | A mount: a share placed at a target path on a system. Desired is what is declared; observed is what the owning system last saw. |

#### Errors

| Status | Description | Type |
|---|---|---|
| `4XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |
| `5XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |

### `mounts_remount_create`

Record one of the remount of mounts by `id`.

| Method | Path | Operation | Needs |
|---|---|---|---|
| `POST` | `/v1/mounts/{id}/remount` | `mounts_remount_create` | — |

#### Parameters

| Name | In | Type | Required | Description |
|---|---|---|---|---|
| `id` | path | `string` | yes |  |
| `dryRun` | query | `boolean` | no |  |

#### Request (`PostArgs_for_MountKey_and_Singleton`)

| Field | Type | Required | Description |
|---|---|---|---|
| `id` | `string` | yes |  |

#### Response 200 (`Mutation_for_RecoverOutcome`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `RecoverOutcome` | no | Outcome of a [`StorageBackend::recover_stale`] sweep: a stale-mount health-probe → force-release → remount → re-probe cycle, plus recovery of declared-but-absent mounts. The reconciler logs this and continues its own recovery (e.g. a hypervisor lifecycle restart) regardless of the result. Domain-owned so consumers (proxmox's wedge recovery) depend only on the `storage` domain, never on a concrete network-share backend. |

#### Errors

| Status | Description | Type |
|---|---|---|
| `4XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |
| `5XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |

## Types

### `BulkFilter_for_MountFilter`

Which rows a bulk PATCH matches: the resource's typed filter, or every row with `all`.

| Field | Type | Required | Description |
|---|---|---|---|
| `all` | `boolean` | no | Match every row; required when no filter field is set. |
| `enabled` | `boolean or null` | no |  |
| `health` | `HealthState or null` | no | One of: `ok`, `degraded`, `down`, `unknown`. |
| `host` | `string or null` | no |  |
| `name` | `string or null` | no |  |
| `shareId` | `string or null` | no |  |

### `BulkResult_for_MountItem`

The result of applying a bulk PATCH plan: every frozen row, in the order it ran.

| Field | Type | Required | Description |
|---|---|---|---|
| `items` | `BulkItem_for_MountItem[]` | yes |  |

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

### `Health`

The health carried by every resource: its state and its findings.

| Field | Type | Required | Description |
|---|---|---|---|
| `findings` | `Finding[]` | no |  |
| `state` | `HealthState` | yes | Overall health of a resource. One of: `ok`, `degraded`, `down`, `unknown`. |

### `MountChanges`

The mount fields to set; every omitted field is left as it is.

| Field | Type | Required | Description |
|---|---|---|---|
| `enabled` | `boolean or null` | no |  |
| `guest` | `string or null` | no | An empty value removes it. |
| `remountPolicy` | `RemountPolicy or null` | no |  |
| `shareId` | `string or null` | no |  |
| `target` | `string or null` | no |  |

### `RecoverOutcome`

Outcome of a [`StorageBackend::recover_stale`] sweep: a stale-mount health-probe → force-release → remount → re-probe cycle, plus recovery of declared-but-absent mounts. The reconciler logs this and continues its own recovery (e.g. a hypervisor lifecycle restart) regardless of the result. Domain-owned so consumers (proxmox's wedge recovery) depend only on the `storage` domain, never on a concrete network-share backend.

| Field | Type | Required | Description |
|---|---|---|---|
| `errors` | `string[]` | yes | Non-fatal errors encountered during recovery. |
| `no_stale_found` | `boolean` | yes | `true` when nothing was stale and nothing was missing (fast path / no-op). |
| `recovered` | `string[]` | yes | Mountpoints that were stale on the first probe and healthy after recovery. |
| `remounted` | `string[]` | yes | Mountpoints declared but absent that were successfully remounted. |
| `still_missing` | `string[]` | yes | Declared-but-absent mountpoints that could not be remounted. |
| `still_stale` | `string[]` | yes | Mountpoints still unhealthy after the recovery sequence. |

### `RemountPolicy`

How this mount is moved to another source or remounted when its storage fails or changes.

| Field | Type | Required | Description |
|---|---|---|---|
| `aggression` | `RemountAggression` | no | How aggressively a re-election may disrupt a busy mount. One of: `safe`, `force`. |
| `drain` | `Drain` | no | Coordinated-drain policy. |
| `failover` | `Failover` | no | Ordered-source fail-over / fail-back policy. |

## Example

```sh
curl -H "Authorization: Bearer $ORCA_TOKEN" "$ORCA_URL/v1/mounts"
```
