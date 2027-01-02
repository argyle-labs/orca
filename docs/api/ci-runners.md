# ci-runners

An act_runner declared as a rootless Podman workload. Jobs run in a nested rootless Podman inside the container; the host socket is never mounted and the cache lives on one declared path under a budget that the disk guard prunes.

## Operations

### `ci-runners_list`

List ci-runners: paged, searchable, filterable and sortable.

| Method | Path | Operation | Needs |
|---|---|---|---|
| `GET` | `/v1/ci-runners` | `ci-runners_list` | — |

#### Parameters

| Name | In | Type | Required | Description |
|---|---|---|---|---|
| `cursor` | query | `string or null` | no | Cursor from the previous page's `nextCursor`; omit for the first page. |
| `limit` | query | `integer or null` | no | Rows per page, 1 to 200; 50 when omitted. |
| `q` | query | `string or null` | no | Server-side search text. |
| `filter` | query | `object` | no | Which CI runners a list returns. |
| `sort` | query | `Sort_for_CiRunnerSortKey or null` | no |  |
| `watch` | query | `boolean` | no |  |

#### Response 200 (`Page_for_CiRunnerWorkload`)

| Field | Type | Required | Description |
|---|---|---|---|
| `findings` | `Finding[]` | no | Findings about the collection as a whole, such as a provider that could not be read; per-item findings stay on each item. |
| `items` | `CiRunnerWorkload[]` | yes | Rows for this page (already limited to the effective page size). |
| `nextCursor` | `string or null` | no | Opaque cursor for the next page, or `None` if this is the last page. |
| `total` | `integer or null` | no | Total number of rows across all pages, when cheap to compute (in-memory lists). `None` when the source can't count without scanning. |

#### Errors

| Status | Description | Type |
|---|---|---|
| `101` | With `watch=true`, a WebSocket; each text message is one of these frames. Close code 4401 means the session is no longer valid: sign in again. | `Change_for_CiRunnerWorkload` |
| `4XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |
| `5XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |

### `ci-runners_upsert`

Create or replace ci-runners by its natural key; `dryRun` returns the plan.

| Method | Path | Operation | Needs |
|---|---|---|---|
| `PUT` | `/v1/ci-runners` | `ci-runners_upsert` | — |

#### Parameters

| Name | In | Type | Required | Description |
|---|---|---|---|---|
| `dryRun` | query | `boolean` | no |  |

#### Request (`CiRunnerWorkload`)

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

#### Response 200 (`Mutation_for_CiRunnerWorkload`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `CiRunnerWorkload` | no | An act_runner declared as a rootless Podman workload. Jobs run in a nested rootless Podman inside the container; the host socket is never mounted and the cache lives on one declared path under a budget that the disk guard prunes. |

#### Errors

| Status | Description | Type |
|---|---|---|
| `4XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |
| `5XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |

### `ci-runners_get`

Read ci-runners.

| Method | Path | Operation | Needs |
|---|---|---|---|
| `GET` | `/v1/ci-runners/{id}` | `ci-runners_get` | — |

#### Parameters

| Name | In | Type | Required | Description |
|---|---|---|---|---|
| `id` | path | `string` | yes |  |
| `watch` | query | `boolean` | no |  |

#### Response 200 (`CiRunnerWorkload`)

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

#### Errors

| Status | Description | Type |
|---|---|---|
| `101` | With `watch=true`, a WebSocket; each text message is one of these frames. Close code 4401 means the session is no longer valid: sign in again. | `Change_for_CiRunnerWorkload` |
| `4XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |
| `5XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |

### `ci-runners_delete`

Delete ci-runners; `dryRun` returns the plan.

| Method | Path | Operation | Needs |
|---|---|---|---|
| `DELETE` | `/v1/ci-runners/{id}` | `ci-runners_delete` | — |

#### Parameters

| Name | In | Type | Required | Description |
|---|---|---|---|---|
| `id` | path | `string` | yes |  |
| `dryRun` | query | `boolean` | no |  |

#### Response 200 (`Mutation_for_CiRunnerWorkload`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `CiRunnerWorkload` | no | An act_runner declared as a rootless Podman workload. Jobs run in a nested rootless Podman inside the container; the host socket is never mounted and the cache lives on one declared path under a budget that the disk guard prunes. |

#### Errors

| Status | Description | Type |
|---|---|---|
| `4XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |
| `5XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |

### `ci-runners_migrate_create`

Record one of the migrate of ci-runners by `id`.

| Method | Path | Operation | Needs |
|---|---|---|---|
| `POST` | `/v1/ci-runners/{id}/migrate` | `ci-runners_migrate_create` | — |

#### Parameters

| Name | In | Type | Required | Description |
|---|---|---|---|---|
| `id` | path | `string` | yes |  |
| `dryRun` | query | `boolean` | no |  |

#### Request (`PostArgs_for_CiRunnerKey_and_Singleton`)

| Field | Type | Required | Description |
|---|---|---|---|
| `id` | `string` | yes |  |

#### Response 200 (`Mutation_for_CiRunnerWorkload`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `CiRunnerWorkload` | no | An act_runner declared as a rootless Podman workload. Jobs run in a nested rootless Podman inside the container; the host socket is never mounted and the cache lives on one declared path under a budget that the disk guard prunes. |

#### Errors

| Status | Description | Type |
|---|---|---|
| `4XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |
| `5XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |

## Types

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

## Example

```sh
curl -H "Authorization: Bearer $ORCA_TOKEN" "$ORCA_URL/v1/ci-runners"
```
