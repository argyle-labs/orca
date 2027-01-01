# rules

## `rules_bulk_patch`

Plan a PATCH of every rules a filter matches, then apply the plan by `planId`.

REST: `PATCH /v1/rules` (`rules_bulk_patch`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `changes` | `RuleChanges or null` | no | The fields to set on every matched row; needed to plan. |
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `filter` | `BulkFilter_for_RuleFilter` | no | Which rows a bulk PATCH matches: the resource's typed filter, or every row with `all`. |
| `maxConcurrent` | `integer or null` | no | The most rows patched at once; 8 when omitted, and never more than 8. |
| `planId` | `string or null` | no | Apply this plan; the filter and changes are taken from it. |

### Output (`Mutation_for_BulkResult_for_RuleItem`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `BulkResult_for_RuleItem` | no | The result of applying a bulk PATCH plan: every frozen row, in the order it ran. |

## `rules_create`

Create rules; `dryRun` returns the plan.

REST: `POST /v1/rules` (`rules_create`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `from` | `TrafficRulePeer or null` | no | The source as JSON, e.g. `{"kind":"network","name":"iot"}`. |
| `kind` | `TrafficRuleKind or null` | no | One of: `allow`, `deny`, `nat-in`, `nat-out`, `unknown`. |
| `name` | `string` | yes | The rule's name. |
| `ports` | `array or null` | no | The destination ports, comma-separated; an empty list means every port. |
| `to` | `TrafficRulePeer or null` | no | The destination as JSON, e.g. `{"kind":"internet"}`. |

### Output (`Mutation_for_RuleItem`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `RuleItem` | no | A firewall or NAT rule between named peers. Core resolves each name to addresses and every registered rule provider applies it where it decides. |

## `rules_delete`

Delete rules; `dryRun` returns the plan.

REST: `DELETE /v1/rules/{id}` (`rules_delete`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `id` | `string (uuid)` | yes |  |

### Output (`Mutation_for_RuleItem`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `RuleItem` | no | A firewall or NAT rule between named peers. Core resolves each name to addresses and every registered rule provider applies it where it decides. |

## `rules_get`

Read rules.

REST: `GET /v1/rules/{id}` (`rules_get`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `id` | `string (uuid)` | yes |  |

### Output (`RuleItem`)

| Field | Type | Required | Description |
|---|---|---|---|
| `from` | `TrafficRulePeer` | yes | One side of a rule, by name: a workload, a network, or the internet. |
| `health` | `Health` | yes | The health carried by every resource: its state and its findings. |
| `id` | `string (uuid)` | yes |  |
| `kind` | `TrafficRuleKind` | yes | What a rule does with the traffic it matches. One of: `allow`, `deny`, `nat-in`, `nat-out`, `unknown`. |
| `name` | `string` | no | The rule's name. |
| `ports` | `integer (uint16)[]` | no | The destination ports; empty means every port. |
| `to` | `TrafficRulePeer` | yes | One side of a rule, by name: a workload, a network, or the internet. |

## `rules_list`

List rules: paged, searchable, filterable and sortable.

REST: `GET /v1/rules` (`rules_list`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `cursor` | `string or null` | no | Cursor from the previous page's `nextCursor`; omit for the first page. |
| `filter` | `RuleFilter` | no | The resource's typed filter. |
| `limit` | `integer or null` | no | Rows per page, 1 to 200; 50 when omitted. |
| `q` | `string or null` | no | Server-side search text. |
| `sort` | `Sort_for_RuleSortKey or null` | no |  |

### Output (`Page_for_RuleItem`)

| Field | Type | Required | Description |
|---|---|---|---|
| `findings` | `Finding[]` | no | Findings about the collection as a whole, such as a provider that could not be read; per-item findings stay on each item. |
| `items` | `RuleItem[]` | yes | Rows for this page (already limited to the effective page size). |
| `nextCursor` | `string or null` | no | Opaque cursor for the next page, or `None` if this is the last page. |
| `total` | `integer or null` | no | Total number of rows across all pages, when cheap to compute (in-memory lists). `None` when the source can't count without scanning. |

## `rules_patch`

Set fields of rules; `dryRun` returns the plan.

REST: `PATCH /v1/rules/{id}` (`rules_patch`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `from` | `TrafficRulePeer or null` | no | The source as JSON, e.g. `{"kind":"network","name":"iot"}`. |
| `id` | `string (uuid)` | yes |  |
| `kind` | `TrafficRuleKind or null` | no | One of: `allow`, `deny`, `nat-in`, `nat-out`, `unknown`. |
| `ports` | `array or null` | no | The destination ports, comma-separated; an empty list means every port. |
| `to` | `TrafficRulePeer or null` | no | The destination as JSON, e.g. `{"kind":"internet"}`. |

### Output (`Mutation_for_RuleItem`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `RuleItem` | no | A firewall or NAT rule between named peers. Core resolves each name to addresses and every registered rule provider applies it where it decides. |
