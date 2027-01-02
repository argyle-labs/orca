# accounts

A login on a unit, backed by an orca secret no other account uses. A credential value is never returned.

## Operations

### `accounts_list`

List accounts: paged, searchable, filterable and sortable.

| Method | Path | Operation | Needs |
|---|---|---|---|
| `GET` | `/v1/accounts` | `accounts_list` | — |

#### Parameters

| Name | In | Type | Required | Description |
|---|---|---|---|---|
| `cursor` | query | `string or null` | no | Cursor from the previous page's `nextCursor`; omit for the first page. |
| `limit` | query | `integer or null` | no | Rows per page, 1 to 200; 50 when omitted. |
| `q` | query | `string or null` | no | Server-side search text. |
| `filter` | query | `object` | no | Which accounts a list returns. |
| `sort` | query | `Sort_for_AccountSortKey or null` | no |  |
| `watch` | query | `boolean` | no |  |

#### Response 200 (`Page_for_Account`)

| Field | Type | Required | Description |
|---|---|---|---|
| `findings` | `Finding[]` | no | Findings about the collection as a whole, such as a provider that could not be read; per-item findings stay on each item. |
| `items` | `Account[]` | yes | Rows for this page (already limited to the effective page size). |
| `nextCursor` | `string or null` | no | Opaque cursor for the next page, or `None` if this is the last page. |
| `total` | `integer or null` | no | Total number of rows across all pages, when cheap to compute (in-memory lists). `None` when the source can't count without scanning. |

#### Errors

| Status | Description | Type |
|---|---|---|
| `101` | With `watch=true`, a WebSocket; each text message is one of these frames. Close code 4401 means the session is no longer valid: sign in again. | `Change_for_Account` |
| `4XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |
| `5XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |

### `accounts_create`

Create accounts; `dryRun` returns the plan.

| Method | Path | Operation | Needs |
|---|---|---|---|
| `POST` | `/v1/accounts` | `accounts_create` | — |

#### Parameters

| Name | In | Type | Required | Description |
|---|---|---|---|---|
| `dryRun` | query | `boolean` | no |  |

#### Request (`AccountDraft`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `AccountKind` | yes | One of: `os_user`, `app_user`, `api_key`, `service_token`, `ssh_key`, `unknown`. |
| `managed` | `boolean` | no | The provider creates it on the unit from the secret's current value. |
| `name` | `string` | yes |  |
| `ownerUserId` | `string or null` | no | The orca user this app login belongs to. Owning it is the authority to reveal or rotate it through `users/{id}/credentials`. Only an `app_user` account can have an owner. |
| `provider` | `string` | yes |  |
| `roles` | `string[]` | no |  |
| `secretRef` | `string` | yes |  |
| `tags` | `string[]` | no |  |
| `unitId` | `string (uuid)` | yes |  |

#### Response 200 (`Mutation_for_Account`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `Account` | no | A login on a unit, backed by an orca secret no other account uses. A credential value is never returned. |

#### Errors

| Status | Description | Type |
|---|---|---|
| `4XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |
| `5XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |

### `accounts_bulk_patch`

Plan a PATCH of every accounts a filter matches, then apply the plan by `planId`.

| Method | Path | Operation | Needs |
|---|---|---|---|
| `PATCH` | `/v1/accounts` | `accounts_bulk_patch` | — |

#### Parameters

| Name | In | Type | Required | Description |
|---|---|---|---|---|
| `dryRun` | query | `boolean` | no |  |

#### Request (`BulkPatchArgs_for_AccountListFilter_and_AccountChanges_changes`)

| Field | Type | Required | Description |
|---|---|---|---|
| `changes` | `AccountChanges or null` | no | The fields to set on every matched row; needed to plan. |
| `filter` | `BulkFilter_for_AccountListFilter` | no | Which rows a bulk PATCH matches: the resource's typed filter, or every row with `all`. |
| `maxConcurrent` | `integer or null` | no | The most rows patched at once; 8 when omitted, and never more than 8. |
| `planId` | `string or null` | no | Apply this plan; the filter and changes are taken from it. |

#### Response 200 (`Mutation_for_BulkResult_for_Account`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `BulkResult_for_Account` | no | The result of applying a bulk PATCH plan: every frozen row, in the order it ran. |

#### Errors

| Status | Description | Type |
|---|---|---|
| `4XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |
| `5XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |

### `accounts_get`

Read accounts.

| Method | Path | Operation | Needs |
|---|---|---|---|
| `GET` | `/v1/accounts/{id}` | `accounts_get` | — |

#### Parameters

| Name | In | Type | Required | Description |
|---|---|---|---|---|
| `id` | path | `string` | yes |  |
| `watch` | query | `boolean` | no |  |

#### Response 200 (`Account`)

| Field | Type | Required | Description |
|---|---|---|---|
| `createdAt` | `Timestamp` | yes | UTC instant as an RFC 3339 string. |
| `enabled` | `boolean` | yes |  |
| `id` | `string (uuid)` | yes |  |
| `kind` | `AccountKind` | yes | One of: `os_user`, `app_user`, `api_key`, `service_token`, `ssh_key`, `unknown`. |
| `managed` | `boolean` | yes |  |
| `name` | `string` | yes |  |
| `ownerUserId` | `string or null` | no |  |
| `provider` | `string` | yes |  |
| `roles` | `string[]` | yes |  |
| `secretRef` | `string` | yes |  |
| `state` | `AccountState` | yes | One of: `pending`, `active`. |
| `tags` | `string[]` | yes |  |
| `unitId` | `string (uuid)` | yes |  |
| `updatedAt` | `Timestamp` | yes | UTC instant as an RFC 3339 string. |

#### Errors

| Status | Description | Type |
|---|---|---|
| `101` | With `watch=true`, a WebSocket; each text message is one of these frames. Close code 4401 means the session is no longer valid: sign in again. | `Change_for_Account` |
| `4XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |
| `5XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |

### `accounts_patch`

Set fields of accounts; `dryRun` returns the plan.

| Method | Path | Operation | Needs |
|---|---|---|---|
| `PATCH` | `/v1/accounts/{id}` | `accounts_patch` | — |

#### Parameters

| Name | In | Type | Required | Description |
|---|---|---|---|---|
| `id` | path | `string` | yes |  |
| `dryRun` | query | `boolean` | no |  |

#### Request (`PatchArgs_for_AccountKey_and_AccountChanges_changes`)

| Field | Type | Required | Description |
|---|---|---|---|
| `clearOwner` | `boolean` | no | Take this app login away from its owner. |
| `enabled` | `boolean or null` | no |  |
| `ownerUserId` | `string or null` | no | Hand this app login to another orca user. |
| `roles` | `array or null` | no |  |
| `tags` | `array or null` | no |  |

#### Response 200 (`Mutation_for_Account`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `Account` | no | A login on a unit, backed by an orca secret no other account uses. A credential value is never returned. |

#### Errors

| Status | Description | Type |
|---|---|---|
| `4XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |
| `5XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |

### `accounts_delete`

Delete accounts; `dryRun` returns the plan.

| Method | Path | Operation | Needs |
|---|---|---|---|
| `DELETE` | `/v1/accounts/{id}` | `accounts_delete` | — |

#### Parameters

| Name | In | Type | Required | Description |
|---|---|---|---|---|
| `id` | path | `string` | yes |  |
| `dryRun` | query | `boolean` | no |  |

#### Response 200 (`Mutation_for_Account`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `Account` | no | A login on a unit, backed by an orca secret no other account uses. A credential value is never returned. |

#### Errors

| Status | Description | Type |
|---|---|---|
| `4XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |
| `5XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |

### `accounts_holders_list`

List the holders of one of accounts by `id`, paged.

| Method | Path | Operation | Needs |
|---|---|---|---|
| `GET` | `/v1/accounts/{id}/holders` | `accounts_holders_list` | — |

#### Parameters

| Name | In | Type | Required | Description |
|---|---|---|---|---|
| `id` | path | `string` | yes |  |
| `cursor` | query | `string or null` | no | Cursor from the previous page's `nextCursor`; omit for the first page. |
| `limit` | query | `integer or null` | no | Rows per page, 1 to 200; 50 when omitted. |

#### Response 200 (`Page_for_AccountHolder`)

| Field | Type | Required | Description |
|---|---|---|---|
| `findings` | `Finding[]` | no | Findings about the collection as a whole, such as a provider that could not be read; per-item findings stay on each item. |
| `items` | `AccountHolder[]` | yes | Rows for this page (already limited to the effective page size). |
| `nextCursor` | `string or null` | no | Opaque cursor for the next page, or `None` if this is the last page. |
| `total` | `integer or null` | no | Total number of rows across all pages, when cheap to compute (in-memory lists). `None` when the source can't count without scanning. |

#### Errors

| Status | Description | Type |
|---|---|---|
| `4XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |
| `5XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |

### `accounts_holders_create`

Record one of the holders of accounts by `id`.

| Method | Path | Operation | Needs |
|---|---|---|---|
| `POST` | `/v1/accounts/{id}/holders` | `accounts_holders_create` | — |

#### Parameters

| Name | In | Type | Required | Description |
|---|---|---|---|---|
| `id` | path | `string` | yes |  |
| `dryRun` | query | `boolean` | no |  |

#### Request (`PostArgs_for_AccountKey_and_AccountHolderBody`)

| Field | Type | Required | Description |
|---|---|---|---|
| `consumerUnitId` | `string (uuid)` | yes |  |
| `id` | `string (uuid)` | yes |  |
| `provider` | `string` | yes |  |
| `setting` | `string` | yes |  |

#### Response 200 (`Mutation_for_AccountHolder`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `AccountHolder` | no |  |

#### Errors

| Status | Description | Type |
|---|---|---|
| `4XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |
| `5XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |

### `accounts_recover_create`

Record one of the recover of accounts by `id`.

| Method | Path | Operation | Needs |
|---|---|---|---|
| `POST` | `/v1/accounts/{id}/recover` | `accounts_recover_create` | — |

#### Parameters

| Name | In | Type | Required | Description |
|---|---|---|---|---|
| `id` | path | `string` | yes |  |
| `dryRun` | query | `boolean` | no |  |

#### Request (`PostArgs_for_AccountKey_and_Singleton`)

| Field | Type | Required | Description |
|---|---|---|---|
| `id` | `string (uuid)` | yes |  |

#### Response 200 (`Mutation_for_AccountRotateReport`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `AccountRotateReport` | no |  |

#### Errors

| Status | Description | Type |
|---|---|---|
| `4XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |
| `5XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |

### `accounts_rotate_create`

Record one of the rotate of accounts by `id`.

| Method | Path | Operation | Needs |
|---|---|---|---|
| `POST` | `/v1/accounts/{id}/rotate` | `accounts_rotate_create` | — |

#### Parameters

| Name | In | Type | Required | Description |
|---|---|---|---|---|
| `id` | path | `string` | yes |  |
| `dryRun` | query | `boolean` | no |  |

#### Request (`PostArgs_for_AccountKey_and_Singleton`)

| Field | Type | Required | Description |
|---|---|---|---|
| `id` | `string (uuid)` | yes |  |

#### Response 200 (`Mutation_for_AccountRotateReport`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `AccountRotateReport` | no |  |

#### Errors

| Status | Description | Type |
|---|---|---|
| `4XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |
| `5XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |

### `accounts_rotations_list`

List the rotations of one of accounts by `id`, paged.

| Method | Path | Operation | Needs |
|---|---|---|---|
| `GET` | `/v1/accounts/{id}/rotations` | `accounts_rotations_list` | — |

#### Parameters

| Name | In | Type | Required | Description |
|---|---|---|---|---|
| `id` | path | `string` | yes |  |
| `cursor` | query | `string or null` | no | Cursor from the previous page's `nextCursor`; omit for the first page. |
| `limit` | query | `integer or null` | no | Rows per page, 1 to 200; 50 when omitted. |

#### Response 200 (`Page_for_Rotation`)

| Field | Type | Required | Description |
|---|---|---|---|
| `findings` | `Finding[]` | no | Findings about the collection as a whole, such as a provider that could not be read; per-item findings stay on each item. |
| `items` | `Rotation[]` | yes | Rows for this page (already limited to the effective page size). |
| `nextCursor` | `string or null` | no | Opaque cursor for the next page, or `None` if this is the last page. |
| `total` | `integer or null` | no | Total number of rows across all pages, when cheap to compute (in-memory lists). `None` when the source can't count without scanning. |

#### Errors

| Status | Description | Type |
|---|---|---|
| `4XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |
| `5XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |

### `accounts_unbind_create`

Record one of the unbind of accounts by `id`.

| Method | Path | Operation | Needs |
|---|---|---|---|
| `POST` | `/v1/accounts/{id}/unbind` | `accounts_unbind_create` | — |

#### Parameters

| Name | In | Type | Required | Description |
|---|---|---|---|---|
| `id` | path | `string` | yes |  |
| `dryRun` | query | `boolean` | no |  |

#### Request (`PostArgs_for_AccountKey_and_AccountUnbindBody`)

| Field | Type | Required | Description |
|---|---|---|---|
| `consumerUnitId` | `string (uuid)` | yes |  |
| `id` | `string (uuid)` | yes |  |
| `setting` | `string` | yes |  |

#### Response 200 (`Mutation_for_AccountUnbound`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `AccountUnbound` | no | Whether the holder binding was forgotten. |

#### Errors

| Status | Description | Type |
|---|---|---|
| `4XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |
| `5XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |

### `accounts_verify_create`

Record one of the verify of accounts by `id`.

| Method | Path | Operation | Needs |
|---|---|---|---|
| `POST` | `/v1/accounts/{id}/verify` | `accounts_verify_create` | — |

#### Parameters

| Name | In | Type | Required | Description |
|---|---|---|---|---|
| `id` | path | `string` | yes |  |
| `dryRun` | query | `boolean` | no |  |

#### Request (`PostArgs_for_AccountKey_and_Singleton`)

| Field | Type | Required | Description |
|---|---|---|---|
| `id` | `string (uuid)` | yes |  |

#### Response 200 (`Mutation_for_AccountVerifyReport`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `AccountVerifyReport` | no |  |

#### Errors

| Status | Description | Type |
|---|---|---|
| `4XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |
| `5XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |

## Types

### `AccountChanges`

The account fields to set; every omitted field is left as it is.

| Field | Type | Required | Description |
|---|---|---|---|
| `clearOwner` | `boolean` | no | Take this app login away from its owner. |
| `enabled` | `boolean or null` | no |  |
| `ownerUserId` | `string or null` | no | Hand this app login to another orca user. |
| `roles` | `array or null` | no |  |
| `tags` | `array or null` | no |  |

### `AccountHolder`

| Field | Type | Required | Description |
|---|---|---|---|
| `accountId` | `string (uuid)` | yes |  |
| `consumerUnitId` | `string (uuid)` | yes |  |
| `createdAt` | `Timestamp` | yes | UTC instant as an RFC 3339 string. |
| `provider` | `string` | yes |  |
| `setting` | `string` | yes |  |

### `AccountRotateReport`

| Field | Type | Required | Description |
|---|---|---|---|
| `accountId` | `string (uuid)` | yes |  |
| `failure` | `RotateFailure or null` | no |  |
| `name` | `string` | yes |  |
| `rollbackErrors` | `string[]` | no |  |
| `rotationId` | `string or null` | no |  |
| `secretRef` | `string` | yes |  |
| `status` | `RotateStatus` | yes | One of: `planned`, `rotated`, `failed`, `rolled_back`, `rollback_incomplete`, `recovered`. |
| `targets` | `RotateTarget[]` | yes |  |
| `vaultRestored` | `boolean or null` | no |  |

### `AccountUnbound`

Whether the holder binding was forgotten.

| Field | Type | Required | Description |
|---|---|---|---|
| `deleted` | `boolean` | yes |  |

### `AccountVerifyReport`

| Field | Type | Required | Description |
|---|---|---|---|
| `accountId` | `string (uuid)` | yes |  |
| `inSync` | `boolean` | yes |  |
| `name` | `string` | yes |  |
| `secretRef` | `string` | yes |  |
| `targets` | `VerifyTarget[]` | yes |  |

### `BulkFilter_for_AccountListFilter`

Which rows a bulk PATCH matches: the resource's typed filter, or every row with `all`.

| Field | Type | Required | Description |
|---|---|---|---|
| `all` | `boolean` | no | Match every row; required when no filter field is set. |
| `provider` | `string or null` | no |  |
| `unitId` | `string or null` | no |  |

### `BulkResult_for_Account`

The result of applying a bulk PATCH plan: every frozen row, in the order it ran.

| Field | Type | Required | Description |
|---|---|---|---|
| `items` | `BulkItem_for_Account[]` | yes |  |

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

### `Rotation`

| Field | Type | Required | Description |
|---|---|---|---|
| `accountId` | `string (uuid)` | yes |  |
| `error` | `string or null` | no |  |
| `id` | `string (uuid)` | yes |  |
| `secretRef` | `string` | yes |  |
| `startedAt` | `Timestamp` | yes | UTC instant as an RFC 3339 string. |
| `status` | `JournalStatus` | yes | One of: `running`, `rotated`, `failed`, `rolled_back`, `rollback_incomplete`, `recovered`. |
| `step` | `JournalStep` | yes | One of: `started`, `stored`, `applied`, `verified`, `rolling_back`, `done`. |
| `updatedAt` | `Timestamp` | yes | UTC instant as an RFC 3339 string. |

## Example

```sh
curl -H "Authorization: Bearer $ORCA_TOKEN" "$ORCA_URL/v1/accounts"
```
