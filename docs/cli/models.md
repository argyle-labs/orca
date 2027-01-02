# `orca models`

Manage models

## `orca models bulk-patch`

Plan a PATCH of every models a filter matches, then apply the plan by `planId`.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no | `false` | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--name` | `NAME` | no |  |  |
| `--provider` | `backend \| lmstudio \| ollama \| agent-host \| unknown` | no |  |  |
| `--is-default` | `true \| false` | no |  |  |
| `--enabled` | `true \| false` | no |  |  |
| `--health` | `ok \| degraded \| down \| unknown` | no |  |  |
| `--all` | `flag` | no | `false` | Match every row; required when no filter field is set. |
| `--changes` | `CHANGES` | no |  | The fields to set on every matched row; needed to plan. |
| `--plan-id` | `PLAN_ID` | no |  | Apply this plan; the filter and changes are taken from it. |
| `--max-concurrent` | `MAX_CONCURRENT` | no |  | The most rows patched at once; 8 when omitted, and never more than 8. |

## `orca models create`

Create models; `dryRun` returns the plan.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no | `false` | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--name` | `NAME` | yes |  |  |
| `--provider` | `backend \| lmstudio \| ollama \| agent-host \| unknown` | yes |  |  |
| `--endpoint` | `ENDPOINT` | no |  | Required for `lmstudio`, `ollama` and `backend`, refused for `agent-host`. |
| `--model-name` | `MODEL_NAME` | no | `` |  |
| `--is-default` | `flag` | no | `false` | Make this the default; the previous default is cleared. |
| `--api-key` | `API_KEY` | no |  | The API key. Write-only: it is never returned. |

## `orca models delete`

Delete models; `dryRun` returns the plan.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no | `false` | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--id` | `ID` | yes |  |  |

## `orca models get`

Read models.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--id` | `ID` | yes |  |  |

## `orca models list`

List models: paged, searchable, filterable and sortable.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--cursor` | `CURSOR` | no |  | Cursor from the previous page's `nextCursor`; omit for the first page. |
| `--limit` | `LIMIT` | no |  | Rows per page, 1 to 200; 50 when omitted. |
| `--q` | `Q` | no |  | Server-side search text. |
| `--name` | `NAME` | no |  |  |
| `--provider` | `backend \| lmstudio \| ollama \| agent-host \| unknown` | no |  |  |
| `--is-default` | `true \| false` | no |  |  |
| `--enabled` | `true \| false` | no |  |  |
| `--health` | `ok \| degraded \| down \| unknown` | no |  |  |
| `--sort` | `name \| provider \| created-at` | no |  | The resource's sort key. |
| `--dir` | `asc \| desc` | no | `asc` |  |

## `orca models patch`

Set fields of models; `dryRun` returns the plan.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no | `false` | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--id` | `ID` | yes |  |  |
| `--provider` | `backend \| lmstudio \| ollama \| agent-host \| unknown` | no |  |  |
| `--endpoint` | `ENDPOINT` | no |  | The endpoint; an empty value removes it. |
| `--model-name` | `MODEL_NAME` | no |  |  |
| `--is-default` | `true \| false` | no |  | Make this the default; the previous default is cleared. |
| `--enabled` | `true \| false` | no |  |  |
| `--api-key` | `API_KEY` | no |  | A new API key; an empty value removes the stored key. Write-only: it is never returned. |

## `orca models watch`

Stream every change to the rows a query matches, as it happens.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--cursor` | `CURSOR` | no |  | Cursor from the previous page's `nextCursor`; omit for the first page. |
| `--limit` | `LIMIT` | no |  | Rows per page, 1 to 200; 50 when omitted. |
| `--q` | `Q` | no |  | Server-side search text. |
| `--name` | `NAME` | no |  |  |
| `--provider` | `backend \| lmstudio \| ollama \| agent-host \| unknown` | no |  |  |
| `--is-default` | `true \| false` | no |  |  |
| `--enabled` | `true \| false` | no |  |  |
| `--health` | `ok \| degraded \| down \| unknown` | no |  |  |
| `--sort` | `name \| provider \| created-at` | no |  | The resource's sort key. |
| `--dir` | `asc \| desc` | no | `asc` |  |

## Example

```sh
orca models bulk-patch
```
