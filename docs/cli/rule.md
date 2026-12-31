# `orca rule`

Manage rule

## `orca rule bulk-patch`

Plan a PATCH of every rule a filter matches, then apply the plan by `planId`.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no |  | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--name` | `NAME` | no |  |  |
| `--kind` | `allow \| deny \| nat-in \| nat-out \| unknown` | no |  |  |
| `--peer` | `PEER` | no |  | Rules with a peer of this name on either side. |
| `--health` | `ok \| degraded \| down \| unknown` | no |  |  |
| `--all` | `flag` | no |  | Match every row; required when no filter field is set. |
| `--changes` | `CHANGES` | no |  | The fields to set on every matched row; needed to plan. |
| `--plan-id` | `PLAN_ID` | no |  | Apply this plan; the filter and changes are taken from it. |
| `--max-concurrent` | `MAX_CONCURRENT` | no |  | The most rows patched at once; 8 when omitted, and never more than 8. |

## `orca rule create`

Create rule; `dryRun` returns the plan.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no |  | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--name` | `NAME` | yes |  | The rule's name. |
| `--kind` | `allow \| deny \| nat-in \| nat-out \| unknown` | no |  |  |
| `--from` | `FROM` | no |  | The source as JSON, e.g. `{"kind":"network","name":"iot"}`. |
| `--to` | `TO` | no |  | The destination as JSON, e.g. `{"kind":"internet"}`. |
| `--ports` | `PORTS...` | no |  | The destination ports, comma-separated; an empty list means every port. |

## `orca rule delete`

Delete rule; `dryRun` returns the plan.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no |  | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--id` | `ID` | yes |  |  |

## `orca rule get`

Read rule.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--id` | `ID` | yes |  |  |

## `orca rule list`

List rule: paged, searchable, filterable and sortable.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--cursor` | `CURSOR` | no |  | Cursor from the previous page's `nextCursor`; omit for the first page. |
| `--limit` | `LIMIT` | no |  | Rows per page, 1 to 200; 50 when omitted. |
| `--q` | `Q` | no |  | Server-side search text. |
| `--name` | `NAME` | no |  |  |
| `--kind` | `allow \| deny \| nat-in \| nat-out \| unknown` | no |  |  |
| `--peer` | `PEER` | no |  | Rules with a peer of this name on either side. |
| `--health` | `ok \| degraded \| down \| unknown` | no |  |  |
| `--sort` | `name \| kind` | no |  | The resource's sort key. |
| `--dir` | `asc \| desc` | no | `asc` |  |

## `orca rule patch`

Set fields of rule; `dryRun` returns the plan.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no |  | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--id` | `ID` | yes |  |  |
| `--kind` | `allow \| deny \| nat-in \| nat-out \| unknown` | no |  |  |
| `--from` | `FROM` | no |  | The source as JSON, e.g. `{"kind":"network","name":"iot"}`. |
| `--to` | `TO` | no |  | The destination as JSON, e.g. `{"kind":"internet"}`. |
| `--ports` | `PORTS...` | no |  | The destination ports, comma-separated; an empty list means every port. |

## Example

```sh
orca rule bulk-patch
```
