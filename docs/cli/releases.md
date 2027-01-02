# `orca releases`

Manage releases

## `orca releases bulk-patch`

Plan a PATCH of every releases a filter matches, then apply the plan by `planId`.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no | `false` | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--host` | `HOST` | no |  |  |
| `--repo-url` | `REPO_URL` | no |  |  |
| `--stage` | `draft \| prerelease \| stable` | no |  |  |
| `--all` | `flag` | no | `false` | Match every row; required when no filter field is set. |
| `--changes` | `CHANGES` | no |  | The fields to set on every matched row; needed to plan. |
| `--plan-id` | `PLAN_ID` | no |  | Apply this plan; the filter and changes are taken from it. |
| `--max-concurrent` | `MAX_CONCURRENT` | no |  | The most rows patched at once; 8 when omitted, and never more than 8. |

## `orca releases get`

Read releases.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--host` | `HOST` | no |  |  |
| `--repo-url` | `REPO_URL` | yes |  |  |
| `--tag` | `TAG` | yes |  |  |

## `orca releases list`

List releases: paged, searchable, filterable and sortable.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--cursor` | `CURSOR` | no |  | Cursor from the previous page's `nextCursor`; omit for the first page. |
| `--limit` | `LIMIT` | no |  | Rows per page, 1 to 200; 50 when omitted. |
| `--q` | `Q` | no |  | Server-side search text. |
| `--host` | `HOST` | no |  |  |
| `--repo-url` | `REPO_URL` | no |  |  |
| `--stage` | `draft \| prerelease \| stable` | no |  |  |
| `--sort` | `host \| tag` | no |  | The resource's sort key. |
| `--dir` | `asc \| desc` | no | `asc` |  |

## `orca releases patch`

Set fields of releases; `dryRun` returns the plan.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no | `false` | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--host` | `HOST` | no |  |  |
| `--repo-url` | `REPO_URL` | yes |  |  |
| `--tag` | `TAG` | yes |  |  |
| `--state` | `prerelease \| stable` | no |  |  |
| `--approval-id` | `APPROVAL_ID` | no |  | The granted approval for this host, repository and tag; `stable` is refused without one. |

## `orca releases watch`

Stream every change to the rows a query matches, as it happens.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--cursor` | `CURSOR` | no |  | Cursor from the previous page's `nextCursor`; omit for the first page. |
| `--limit` | `LIMIT` | no |  | Rows per page, 1 to 200; 50 when omitted. |
| `--q` | `Q` | no |  | Server-side search text. |
| `--host` | `HOST` | no |  |  |
| `--repo-url` | `REPO_URL` | no |  |  |
| `--stage` | `draft \| prerelease \| stable` | no |  |  |
| `--sort` | `host \| tag` | no |  | The resource's sort key. |
| `--dir` | `asc \| desc` | no | `asc` |  |

## Example

```sh
orca releases bulk-patch
```
