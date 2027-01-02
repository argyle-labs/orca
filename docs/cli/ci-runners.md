# `orca ci-runners`

Manage ci-runners

## `orca ci-runners delete`

Delete ci-runners; `dryRun` returns the plan.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no | `false` | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--id` | `ID` | yes |  |  |

## `orca ci-runners get`

Read ci-runners.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--id` | `ID` | yes |  |  |

## `orca ci-runners list`

List ci-runners: paged, searchable, filterable and sortable.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--cursor` | `CURSOR` | no |  | Cursor from the previous page's `nextCursor`; omit for the first page. |
| `--limit` | `LIMIT` | no |  | Rows per page, 1 to 200; 50 when omitted. |
| `--q` | `Q` | no |  | Server-side search text. |
| `--host` | `HOST` | no |  |  |
| `--sort` | `id` | no |  | The resource's sort key. |
| `--dir` | `asc \| desc` | no | `asc` |  |

## `orca ci-runners migrate`

Manage migrate

### `orca ci-runners migrate create`

Record one of the migrate of ci-runners by `id`.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no | `false` | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--id` | `ID` | yes |  |  |

## `orca ci-runners upsert`

Create or replace ci-runners by its natural key; `dryRun` returns the plan.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no | `false` | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--id` | `ID` | yes |  |  |
| `--host` | `HOST` | yes |  |  |
| `--image` | `IMAGE` | no |  |  |
| `--run-as` | `RUN_AS` | yes |  | Unprivileged host account that owns the rootless Podman store. |
| `--cache-root` | `CACHE_ROOT` | yes |  | Absolute cache path, bind-mounted as the runner's cache and work root. |
| `--cache-budget-gb` | `CACHE_BUDGET_GB` | yes |  |  |
| `--label` | `LABELS...` | no |  |  |
| `--extra-mount` | `EXTRA_MOUNTS...` | no |  |  |
| `--privileged` | `flag` | no | `false` |  |
| `--root-justification` | `ROOT_JUSTIFICATION` | no |  | Required when `runAs` is root; names why root is unavoidable. |

## `orca ci-runners watch`

Stream every change to the rows a query matches, as it happens.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--cursor` | `CURSOR` | no |  | Cursor from the previous page's `nextCursor`; omit for the first page. |
| `--limit` | `LIMIT` | no |  | Rows per page, 1 to 200; 50 when omitted. |
| `--q` | `Q` | no |  | Server-side search text. |
| `--host` | `HOST` | no |  |  |
| `--sort` | `id` | no |  | The resource's sort key. |
| `--dir` | `asc \| desc` | no | `asc` |  |

## Example

```sh
orca ci-runners delete --id <ID>
```
