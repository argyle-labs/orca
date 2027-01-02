# `orca secrets`

Manage secrets

## `orca secrets bulk-patch`

Plan a PATCH of every secrets a filter matches, then apply the plan by `planId`.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no | `false` | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--name` | `NAME` | no |  |  |
| `--source` | `SOURCE` | no |  | Only secrets held by this source. |
| `--all` | `flag` | no | `false` | Match every row; required when no filter field is set. |
| `--changes` | `CHANGES` | no |  | The fields to set on every matched row; needed to plan. |
| `--plan-id` | `PLAN_ID` | no |  | Apply this plan; the filter and changes are taken from it. |
| `--max-concurrent` | `MAX_CONCURRENT` | no |  | The most rows patched at once; 8 when omitted, and never more than 8. |

## `orca secrets create`

Create secrets; `dryRun` returns the plan.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no | `false` | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--name` | `NAME` | yes |  |  |
| `--source` | `SOURCE` | no | `inline` | The source holding the value; `inline` when omitted. |
| `--path` | `PATH` | no |  | The value's path in its source; required for every source but `inline`. |
| `--value` | `VALUE` | no |  | The value of an `inline` secret. Write-only: it is never returned. |
| `--description` | `DESCRIPTION` | no |  |  |
| `--grant` | `GRANTS...` | no |  | Who may read the value. |
| `--value-stdin` | `flag` | no | `false` | Read this value from stdin, keeping it out of argv; preferred. |

## `orca secrets delete`

Delete secrets; `dryRun` returns the plan.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no | `false` | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--id` | `ID` | yes |  |  |

## `orca secrets get`

Read secrets.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--id` | `ID` | yes |  |  |

## `orca secrets inject`

Render a template, replacing each `{{ secret "name" }}` with that secret's value, read through a reveal on the local daemon. Local only; CLI only.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--in-file` | `IN-FILE` | no |  | Template to render. Omitted, the template is read from stdin. `{{ secret "name" }}` is replaced; write `{{{{` for a literal `{{`, so `{{{{ secrets.X }}` renders `{{ secrets.X }}`. |
| `--out-file` | `OUT-FILE` | no |  | Write the rendered text here with mode 0600. Omitted, it goes to stdout. |

## `orca secrets list`

List secrets: paged, searchable, filterable and sortable.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--cursor` | `CURSOR` | no |  | Cursor from the previous page's `nextCursor`; omit for the first page. |
| `--limit` | `LIMIT` | no |  | Rows per page, 1 to 200; 50 when omitted. |
| `--q` | `Q` | no |  | Server-side search text. |
| `--name` | `NAME` | no |  |  |
| `--source` | `SOURCE` | no |  | Only secrets held by this source. |
| `--sort` | `name \| updated-at` | no |  | The resource's sort key. |
| `--dir` | `asc \| desc` | no | `asc` |  |

## `orca secrets patch`

Set fields of secrets; `dryRun` returns the plan.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no | `false` | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--id` | `ID` | yes |  |  |
| `--source` | `SOURCE` | no |  |  |
| `--path` | `PATH` | no |  |  |
| `--value` | `VALUE` | no |  | A new value, written through the source; set only by a PATCH of one secret, never a bulk patch. Write-only: it is never returned. |
| `--description` | `DESCRIPTION` | no |  |  |
| `--grant` | `GRANTS...` | no |  | Every grant the secret should have; replaces the current grants. |
| `--value-stdin` | `flag` | no | `false` | Read this value from stdin, keeping it out of argv; preferred. |

## `orca secrets reveals`

Manage reveals

### `orca secrets reveals create`

Record one of the reveals of secrets by `id`.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no | `false` | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--id` | `ID` | yes |  |  |
| `--reason` | `REASON` | yes |  |  |

## `orca secrets run`

Resolve each `{{ secret "name" }}` in an env file through a reveal on the local daemon and replace this process with the command, the resolved values set as environment variables. `${VAR}` expands from the current environment; single quotes are literal. OP_* and ORCA_* variables are not passed to the command. Local only; CLI only.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--env-file` | `ENV-FILE` | yes |  | Lines of NAME=<scheme>://... or NAME={{ secret "name" }}. |
| `<COMMAND>` | `COMMAND...` | yes |  | Command to run, after `--`. |

## `orca secrets upsert`

Create or replace secrets by its natural key; `dryRun` returns the plan.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no | `false` | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--name` | `NAME` | yes |  |  |
| `--source` | `SOURCE` | no | `inline` | The source holding the value; `inline` when omitted. |
| `--path` | `PATH` | no |  | The value's path in its source; required for every source but `inline`. |
| `--value` | `VALUE` | no |  | The value of an `inline` secret. Write-only: it is never returned. |
| `--description` | `DESCRIPTION` | no |  |  |
| `--grant` | `GRANTS...` | no |  | Who may read the value. |
| `--value-stdin` | `flag` | no | `false` | Read this value from stdin, keeping it out of argv; preferred. |

## `orca secrets watch`

Stream every change to the rows a query matches, as it happens.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--cursor` | `CURSOR` | no |  | Cursor from the previous page's `nextCursor`; omit for the first page. |
| `--limit` | `LIMIT` | no |  | Rows per page, 1 to 200; 50 when omitted. |
| `--q` | `Q` | no |  | Server-side search text. |
| `--name` | `NAME` | no |  |  |
| `--source` | `SOURCE` | no |  | Only secrets held by this source. |
| `--sort` | `name \| updated-at` | no |  | The resource's sort key. |
| `--dir` | `asc \| desc` | no | `asc` |  |

## Example

```sh
orca secrets bulk-patch
```
