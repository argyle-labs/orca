# rule

## `rule_bulk_patch`

Plan a PATCH of every rule a filter matches, then apply the plan by `planId`.

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `changes` | `RuleChanges or null` | no | The fields to set on every matched row; needed to plan. |
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `filter` | `BulkFilter_for_RuleFilter` | no | Which rows a bulk PATCH matches: the resource's typed filter, or every row with `all`. |
| `maxConcurrent` | `integer or null` | no | The most rows patched at once; 8 when omitted, and never more than 8. |
| `planId` | `string or null` | no | Apply this plan; the filter and changes are taken from it. |

## `rule_create`

Create rule; `dryRun` returns the plan.

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `from` | `TrafficRulePeer or null` | no | The source as JSON, e.g. `{"kind":"network","name":"iot"}`. |
| `kind` | `TrafficRuleKind or null` | no | One of: `allow`, `deny`, `nat-in`, `nat-out`, `unknown`. |
| `name` | `string` | yes | The rule's name. |
| `ports` | `array or null` | no | The destination ports, comma-separated; an empty list means every port. |
| `to` | `TrafficRulePeer or null` | no | The destination as JSON, e.g. `{"kind":"internet"}`. |

## `rule_delete`

Delete rule; `dryRun` returns the plan.

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `id` | `string (uuid)` | yes |  |

## `rule_get`

Read rule.

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `id` | `string (uuid)` | yes |  |

## `rule_list`

List rule: paged, searchable, filterable and sortable.

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `cursor` | `string or null` | no | Cursor from the previous page's `nextCursor`; omit for the first page. |
| `filter` | `RuleFilter` | no | The resource's typed filter. |
| `limit` | `integer or null` | no | Rows per page, 1 to 200; 50 when omitted. |
| `q` | `string or null` | no | Server-side search text. |
| `sort` | `Sort_for_RuleSortKey or null` | no |  |

## `rule_patch`

Set fields of rule; `dryRun` returns the plan.

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `from` | `TrafficRulePeer or null` | no | The source as JSON, e.g. `{"kind":"network","name":"iot"}`. |
| `id` | `string (uuid)` | yes |  |
| `kind` | `TrafficRuleKind or null` | no | One of: `allow`, `deny`, `nat-in`, `nat-out`, `unknown`. |
| `ports` | `array or null` | no | The destination ports, comma-separated; an empty list means every port. |
| `to` | `TrafficRulePeer or null` | no | The destination as JSON, e.g. `{"kind":"internet"}`. |
