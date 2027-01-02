# routes

The names a workload is published under and the LAN address they point at. Writing one publishes its DNS records, proxy entries and port forwards through every registered realizer.

## Operations

### `spec`

| Method | Path | Operation | Needs |
|---|---|---|---|
| `GET` | `/v1/openapi.json` | `spec` | — |

#### Errors

| Status | Description | Type |
|---|---|---|
| `4XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |
| `5XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |
| `default` | spec | `` |

### `routes_list`

List routes: paged, searchable, filterable and sortable.

| Method | Path | Operation | Needs |
|---|---|---|---|
| `GET` | `/v1/routes` | `routes_list` | — |

#### Parameters

| Name | In | Type | Required | Description |
|---|---|---|---|---|
| `cursor` | query | `string or null` | no | Cursor from the previous page's `nextCursor`; omit for the first page. |
| `limit` | query | `integer or null` | no | Rows per page, 1 to 200; 50 when omitted. |
| `q` | query | `string or null` | no | Server-side search text. |
| `filter` | query | `object` | no | Which routes a list returns. |
| `sort` | query | `Sort_for_RouteSortKey or null` | no |  |
| `watch` | query | `boolean` | no |  |

#### Response 200 (`Page_for_WorkloadRoute`)

| Field | Type | Required | Description |
|---|---|---|---|
| `findings` | `Finding[]` | no | Findings about the collection as a whole, such as a provider that could not be read; per-item findings stay on each item. |
| `items` | `WorkloadRoute[]` | yes | Rows for this page (already limited to the effective page size). |
| `nextCursor` | `string or null` | no | Opaque cursor for the next page, or `None` if this is the last page. |
| `total` | `integer or null` | no | Total number of rows across all pages, when cheap to compute (in-memory lists). `None` when the source can't count without scanning. |

#### Errors

| Status | Description | Type |
|---|---|---|
| `101` | With `watch=true`, a WebSocket; each text message is one of these frames. Close code 4401 means the session is no longer valid: sign in again. | `Change_for_WorkloadRoute` |
| `4XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |
| `5XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |

### `routes_create`

Create routes; `dryRun` returns the plan.

| Method | Path | Operation | Needs |
|---|---|---|---|
| `POST` | `/v1/routes` | `routes_create` | — |

#### Parameters

| Name | In | Type | Required | Description |
|---|---|---|---|---|
| `dryRun` | query | `boolean` | no |  |

#### Request (`RouteDraft`)

| Field | Type | Required | Description |
|---|---|---|---|
| `fqdn` | `string or null` | no |  |
| `lan` | `string or null` | no |  |
| `proxy` | `RouteProxy or null` | no | The proxy upstream as JSON, e.g. `{"scheme":"http","port":32400}`. |
| `public` | `string or null` | no |  |
| `tailnet` | `string or null` | no |  |
| `target` | `string (uuid)` | yes | The id of the workload to publish. |

#### Response 200 (`Mutation_for_WorkloadRoute`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `WorkloadRoute` | no | The names a workload is published under and the LAN address they point at. Writing one publishes its DNS records, proxy entries and port forwards through every registered realizer. |

#### Errors

| Status | Description | Type |
|---|---|---|
| `4XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |
| `5XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |

### `routes_bulk_patch`

Plan a PATCH of every routes a filter matches, then apply the plan by `planId`.

| Method | Path | Operation | Needs |
|---|---|---|---|
| `PATCH` | `/v1/routes` | `routes_bulk_patch` | — |

#### Parameters

| Name | In | Type | Required | Description |
|---|---|---|---|---|
| `dryRun` | query | `boolean` | no |  |

#### Request (`BulkPatchArgs_for_RouteFilter_and_RouteChanges_changes`)

| Field | Type | Required | Description |
|---|---|---|---|
| `changes` | `RouteChanges or null` | no | The fields to set on every matched row; needed to plan. |
| `filter` | `BulkFilter_for_RouteFilter` | no | Which rows a bulk PATCH matches: the resource's typed filter, or every row with `all`. |
| `maxConcurrent` | `integer or null` | no | The most rows patched at once; 8 when omitted, and never more than 8. |
| `planId` | `string or null` | no | Apply this plan; the filter and changes are taken from it. |

#### Response 200 (`Mutation_for_BulkResult_for_WorkloadRoute`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `BulkResult_for_WorkloadRoute` | no | The result of applying a bulk PATCH plan: every frozen row, in the order it ran. |

#### Errors

| Status | Description | Type |
|---|---|---|
| `4XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |
| `5XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |

### `routes_get`

Read routes.

| Method | Path | Operation | Needs |
|---|---|---|---|
| `GET` | `/v1/routes/{id}` | `routes_get` | — |

#### Parameters

| Name | In | Type | Required | Description |
|---|---|---|---|---|
| `id` | path | `string` | yes |  |
| `watch` | query | `boolean` | no |  |

#### Response 200 (`WorkloadRoute`)

| Field | Type | Required | Description |
|---|---|---|---|
| `fqdn` | `string or null` | no | The internal DNS name, e.g. `plex.home.example`. |
| `health` | `Health` | yes | The health carried by every resource: its state and its findings. |
| `id` | `string (uuid)` | yes | The id of the workload this route publishes. |
| `lan` | `string or null` | no | The LAN host or IP the names resolve to and the proxy forwards to. |
| `proxy` | `RouteProxy or null` | no |  |
| `public` | `string or null` | no | The public DNS name; set means it is reachable from the internet. |
| `tailnet` | `string or null` | no | The name on the tailnet. |
| `target` | `string (uuid)` | yes | The workload this route publishes; the same as `id`. |

#### Errors

| Status | Description | Type |
|---|---|---|
| `101` | With `watch=true`, a WebSocket; each text message is one of these frames. Close code 4401 means the session is no longer valid: sign in again. | `Change_for_WorkloadRoute` |
| `4XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |
| `5XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |

### `routes_patch`

Set fields of routes; `dryRun` returns the plan.

| Method | Path | Operation | Needs |
|---|---|---|---|
| `PATCH` | `/v1/routes/{id}` | `routes_patch` | — |

#### Parameters

| Name | In | Type | Required | Description |
|---|---|---|---|---|
| `id` | path | `string` | yes |  |
| `dryRun` | query | `boolean` | no |  |

#### Request (`PatchArgs_for_RouteKey_and_RouteChanges_changes`)

| Field | Type | Required | Description |
|---|---|---|---|
| `fqdn` | `string or null` | no |  |
| `lan` | `string or null` | no |  |
| `proxy` | `RouteProxy or null` | no | The proxy upstream as JSON, e.g. `{"scheme":"http","port":32400}`. |
| `public` | `string or null` | no |  |
| `tailnet` | `string or null` | no |  |

#### Response 200 (`Mutation_for_WorkloadRoute`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `WorkloadRoute` | no | The names a workload is published under and the LAN address they point at. Writing one publishes its DNS records, proxy entries and port forwards through every registered realizer. |

#### Errors

| Status | Description | Type |
|---|---|---|
| `4XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |
| `5XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |

### `routes_delete`

Delete routes; `dryRun` returns the plan.

| Method | Path | Operation | Needs |
|---|---|---|---|
| `DELETE` | `/v1/routes/{id}` | `routes_delete` | — |

#### Parameters

| Name | In | Type | Required | Description |
|---|---|---|---|---|
| `id` | path | `string` | yes |  |
| `dryRun` | query | `boolean` | no |  |

#### Response 200 (`Mutation_for_WorkloadRoute`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `WorkloadRoute` | no | The names a workload is published under and the LAN address they point at. Writing one publishes its DNS records, proxy entries and port forwards through every registered realizer. |

#### Errors

| Status | Description | Type |
|---|---|---|
| `4XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |
| `5XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |

### `views_handler`

| Method | Path | Operation | Needs |
|---|---|---|---|
| `GET` | `/v1/views` | `views_handler` | — |

#### Errors

| Status | Description | Type |
|---|---|---|
| `4XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |
| `5XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |
| `default` | views_handler | `` |

## Types

### `BulkFilter_for_RouteFilter`

Which rows a bulk PATCH matches: the resource's typed filter, or every row with `all`.

| Field | Type | Required | Description |
|---|---|---|---|
| `all` | `boolean` | no | Match every row; required when no filter field is set. |
| `fqdn` | `string or null` | no | Routes whose internal DNS name is this name or ends with it. |
| `health` | `HealthState or null` | no | One of: `ok`, `degraded`, `down`, `unknown`. |
| `public` | `boolean or null` | no | Only routes with (`true`) or without (`false`) a public name. |
| `target` | `string or null` | no | The id of the workload the route publishes. |

### `BulkResult_for_WorkloadRoute`

The result of applying a bulk PATCH plan: every frozen row, in the order it ran.

| Field | Type | Required | Description |
|---|---|---|---|
| `items` | `BulkItem_for_WorkloadRoute[]` | yes |  |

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

### `RouteChanges`

The route fields to set; an omitted field is left as it is and an empty name removes it.

| Field | Type | Required | Description |
|---|---|---|---|
| `fqdn` | `string or null` | no |  |
| `lan` | `string or null` | no |  |
| `proxy` | `RouteProxy or null` | no | The proxy upstream as JSON, e.g. `{"scheme":"http","port":32400}`. |
| `public` | `string or null` | no |  |
| `tailnet` | `string or null` | no |  |

### `RouteProxy`

How the proxy reaches the workload: the scheme and port of its LAN address.

| Field | Type | Required | Description |
|---|---|---|---|
| `port` | `integer (uint16)` | yes |  |
| `scheme` | `ProxyScheme` | yes | The protocol the proxy speaks to the workload. |

## Example

```sh
curl -H "Authorization: Bearer $ORCA_TOKEN" "$ORCA_URL/v1/openapi.json"
```
