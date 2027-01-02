# alerts

An alert: something orca or an external source raised, until it is dismissed or suppressed.

## Operations

### `alerts_list`

List alerts: paged, searchable, filterable and sortable.

| Method | Path | Operation | Needs |
|---|---|---|---|
| `GET` | `/v1/alerts` | `alerts_list` | — |

#### Parameters

| Name | In | Type | Required | Description |
|---|---|---|---|---|
| `cursor` | query | `string or null` | no | Cursor from the previous page's `nextCursor`; omit for the first page. |
| `limit` | query | `integer or null` | no | Rows per page, 1 to 200; 50 when omitted. |
| `q` | query | `string or null` | no | Server-side search text. |
| `filter` | query | `object` | no | Which alerts a list returns. |
| `sort` | query | `Sort_for_AlertSortKey or null` | no |  |
| `watch` | query | `boolean` | no |  |

#### Response 200 (`Page_for_Notification`)

| Field | Type | Required | Description |
|---|---|---|---|
| `findings` | `Finding[]` | no | Findings about the collection as a whole, such as a provider that could not be read; per-item findings stay on each item. |
| `items` | `Notification[]` | yes | Rows for this page (already limited to the effective page size). |
| `nextCursor` | `string or null` | no | Opaque cursor for the next page, or `None` if this is the last page. |
| `total` | `integer or null` | no | Total number of rows across all pages, when cheap to compute (in-memory lists). `None` when the source can't count without scanning. |

#### Errors

| Status | Description | Type |
|---|---|---|
| `101` | With `watch=true`, a WebSocket; each text message is one of these frames. Close code 4401 means the session is no longer valid: sign in again. | `Change_for_Notification` |
| `4XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |
| `5XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |

### `alerts_create`

Create alerts; `dryRun` returns the plan.

| Method | Path | Operation | Needs |
|---|---|---|---|
| `POST` | `/v1/alerts` | `alerts_create` | — |

#### Parameters

| Name | In | Type | Required | Description |
|---|---|---|---|---|
| `dryRun` | query | `boolean` | no |  |

#### Request (`RaiseInput`)

| Field | Type | Required | Description |
|---|---|---|---|
| `actionable` | `boolean` | no |  |
| `body` | `string or null` | no |  |
| `fix` | `Fix or null` | no |  |
| `key` | `string` | yes |  |
| `kind` | `string` | no |  |
| `severity` | `NotificationSeverity` | yes | Severity ladder. Ordered so `>= Error` is meaningful for audience routing. One of: `info`, `warn`, `error`, `critical`. |
| `source` | `string` | yes |  |
| `sourceRef` | `string or null` | no |  |
| `subject` | `string` | no |  |
| `title` | `string` | yes |  |
| `userId` | `string or null` | no |  |

#### Response 200 (`Mutation_for_Notification`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `Notification` | no | An alert: something orca or an external source raised, until it is dismissed or suppressed. |

#### Errors

| Status | Description | Type |
|---|---|---|
| `4XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |
| `5XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |

### `alerts_bulk_patch`

Plan a PATCH of every alerts a filter matches, then apply the plan by `planId`.

| Method | Path | Operation | Needs |
|---|---|---|---|
| `PATCH` | `/v1/alerts` | `alerts_bulk_patch` | — |

#### Parameters

| Name | In | Type | Required | Description |
|---|---|---|---|---|
| `dryRun` | query | `boolean` | no |  |

#### Request (`BulkPatchArgs_for_AlertFilter_and_AlertChanges_changes`)

| Field | Type | Required | Description |
|---|---|---|---|
| `changes` | `AlertChanges or null` | no | The fields to set on every matched row; needed to plan. |
| `filter` | `BulkFilter_for_AlertFilter` | no | Which rows a bulk PATCH matches: the resource's typed filter, or every row with `all`. |
| `maxConcurrent` | `integer or null` | no | The most rows patched at once; 8 when omitted, and never more than 8. |
| `planId` | `string or null` | no | Apply this plan; the filter and changes are taken from it. |

#### Response 200 (`Mutation_for_BulkResult_for_Notification`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `BulkResult_for_Notification` | no | The result of applying a bulk PATCH plan: every frozen row, in the order it ran. |

#### Errors

| Status | Description | Type |
|---|---|---|
| `4XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |
| `5XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |

### `alerts_get`

Read alerts.

| Method | Path | Operation | Needs |
|---|---|---|---|
| `GET` | `/v1/alerts/{id}` | `alerts_get` | — |

#### Parameters

| Name | In | Type | Required | Description |
|---|---|---|---|---|
| `id` | path | `string` | yes |  |
| `watch` | query | `boolean` | no |  |

#### Response 200 (`Notification`)

| Field | Type | Required | Description |
|---|---|---|---|
| `actionable` | `boolean` | yes | The user can act on it. |
| `audience` | `NotificationAudience` | yes | `user` when it is actionable or at least `error`. One of: `user`, `system`. |
| `body` | `string or null` | no |  |
| `createdAt` | `Timestamp` | yes | UTC instant as an RFC 3339 string. |
| `fix` | `Fix or null` | no |  |
| `id` | `string (uuid)` | yes |  |
| `key` | `string` | yes | Stable dedup id, e.g. `unraid:<host>:<src_id>` or `diag:<provider>:<id>`. |
| `kind` | `string` | yes | What is wrong, stable within its source. |
| `severity` | `NotificationSeverity` | yes | Severity ladder. Ordered so `>= Error` is meaningful for audience routing. One of: `info`, `warn`, `error`, `critical`. |
| `source` | `string` | yes | Where it came from, e.g. `unraid@<host>`. |
| `sourceRef` | `string or null` | no | The source's own id, used to dismiss it at the source. |
| `state` | `NotificationState` | yes | Lifecycle state. One of: `active`, `dismissed`, `suppressed`, `resolved`. |
| `subject` | `string` | yes | What it is wrong with. |
| `title` | `string` | yes |  |
| `updatedAt` | `Timestamp` | yes | UTC instant as an RFC 3339 string. |
| `userId` | `string or null` | no | The user it is aimed at. |

#### Errors

| Status | Description | Type |
|---|---|---|
| `101` | With `watch=true`, a WebSocket; each text message is one of these frames. Close code 4401 means the session is no longer valid: sign in again. | `Change_for_Notification` |
| `4XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |
| `5XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |

### `alerts_patch`

Set fields of alerts; `dryRun` returns the plan.

| Method | Path | Operation | Needs |
|---|---|---|---|
| `PATCH` | `/v1/alerts/{id}` | `alerts_patch` | — |

#### Parameters

| Name | In | Type | Required | Description |
|---|---|---|---|---|
| `id` | path | `string` | yes |  |
| `dryRun` | query | `boolean` | no |  |

#### Request (`PatchArgs_for_AlertKey_and_AlertChanges_changes`)

| Field | Type | Required | Description |
|---|---|---|---|
| `remediate` | `boolean` | no | Plan the alert's automatic remediation; apply the returned plan with `activities.patch`. |
| `state` | `NotificationState or null` | no | `dismissed` acknowledges it and dismisses it at its source when the source can; `suppressed` ignores it for good. One of: `active`, `dismissed`, `suppressed`, `resolved`. |

#### Response 200 (`Mutation_for_Notification`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `Notification` | no | An alert: something orca or an external source raised, until it is dismissed or suppressed. |

#### Errors

| Status | Description | Type |
|---|---|---|
| `4XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |
| `5XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |

## Types

### `AlertChanges`

Dismiss, suppress or reactivate an alert, or plan its remediation.

| Field | Type | Required | Description |
|---|---|---|---|
| `remediate` | `boolean` | no | Plan the alert's automatic remediation; apply the returned plan with `activities.patch`. |
| `state` | `NotificationState or null` | no | `dismissed` acknowledges it and dismisses it at its source when the source can; `suppressed` ignores it for good. One of: `active`, `dismissed`, `suppressed`, `resolved`. |

### `BulkFilter_for_AlertFilter`

Which rows a bulk PATCH matches: the resource's typed filter, or every row with `all`.

| Field | Type | Required | Description |
|---|---|---|---|
| `actionable` | `boolean or null` | no |  |
| `all` | `boolean` | no | Match every row; required when no filter field is set. |
| `audience` | `NotificationAudience or null` | no | One of: `user`, `system`. |
| `key` | `string or null` | no |  |
| `kind` | `string or null` | no |  |
| `severity` | `NotificationSeverity or null` | no | One of: `info`, `warn`, `error`, `critical`. |
| `source` | `string or null` | no |  |
| `state` | `NotificationState or null` | no | One of: `active`, `dismissed`, `suppressed`, `resolved`. |
| `subject` | `string or null` | no |  |
| `userId` | `string or null` | no |  |

### `BulkResult_for_Notification`

The result of applying a bulk PATCH plan: every frozen row, in the order it ran.

| Field | Type | Required | Description |
|---|---|---|---|
| `items` | `BulkItem_for_Notification[]` | yes |  |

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

### `Fix`

How to fix an alert: a page to follow and the remediation orca can plan and apply.

| Field | Type | Required | Description |
|---|---|---|---|
| `remediation` | `Remediation or null` | no |  |
| `url` | `WebUrl or null` | no |  |

## Example

```sh
curl -H "Authorization: Bearer $ORCA_TOKEN" "$ORCA_URL/v1/alerts"
```
