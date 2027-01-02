# `orca accounts`

Manage accounts

## `orca accounts bulk-patch`

Plan a PATCH of every accounts a filter matches, then apply the plan by `planId`.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no | `false` | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--unit-id` | `UNIT_ID` | no |  |  |
| `--provider` | `PROVIDER` | no |  |  |
| `--all` | `flag` | no | `false` | Match every row; required when no filter field is set. |
| `--changes` | `CHANGES` | no |  | The fields to set on every matched row; needed to plan. |
| `--plan-id` | `PLAN_ID` | no |  | Apply this plan; the filter and changes are taken from it. |
| `--max-concurrent` | `MAX_CONCURRENT` | no |  | The most rows patched at once; 8 when omitted, and never more than 8. |

## `orca accounts create`

Create accounts; `dryRun` returns the plan.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no | `false` | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--unit-id` | `UNIT_ID` | yes |  |  |
| `--name` | `NAME` | yes |  |  |
| `--kind` | `KIND` | yes |  |  |
| `--provider` | `PROVIDER` | yes |  |  |
| `--secret-ref` | `SECRET_REF` | yes |  |  |
| `--role` | `ROLES...` | no |  |  |
| `--managed` | `flag` | no | `false` | The provider creates it on the unit from the secret's current value. |
| `--tag` | `TAGS...` | no |  |  |
| `--owner-user-id` | `OWNER_USER_ID` | no |  | The orca user this app login belongs to. Owning it is the authority to reveal or rotate it through `users/{id}/credentials`. Only an `app_user` account can have an owner. |

## `orca accounts delete`

Delete accounts; `dryRun` returns the plan.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no | `false` | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--id` | `ID` | yes |  |  |

## `orca accounts get`

Read accounts.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--id` | `ID` | yes |  |  |

## `orca accounts holders`

Manage holders

### `orca accounts holders create`

Record one of the holders of accounts by `id`.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no | `false` | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--id` | `ID` | yes |  |  |
| `--consumer-unit-id` | `CONSUMER_UNIT_ID` | yes |  |  |
| `--provider` | `PROVIDER` | yes |  |  |
| `--setting` | `SETTING` | yes |  |  |

### `orca accounts holders list`

List the holders of one of accounts by `id`, paged.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--id` | `ID` | yes |  |  |
| `--cursor` | `CURSOR` | no |  | Cursor from the previous page's `nextCursor`; omit for the first page. |
| `--limit` | `LIMIT` | no |  | Rows per page, 1 to 200; 50 when omitted. |

## `orca accounts list`

List accounts: paged, searchable, filterable and sortable.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--cursor` | `CURSOR` | no |  | Cursor from the previous page's `nextCursor`; omit for the first page. |
| `--limit` | `LIMIT` | no |  | Rows per page, 1 to 200; 50 when omitted. |
| `--q` | `Q` | no |  | Server-side search text. |
| `--unit-id` | `UNIT_ID` | no |  |  |
| `--provider` | `PROVIDER` | no |  |  |
| `--sort` | `name \| provider` | no |  | The resource's sort key. |
| `--dir` | `asc \| desc` | no | `asc` |  |

## `orca accounts patch`

Set fields of accounts; `dryRun` returns the plan.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no | `false` | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--id` | `ID` | yes |  |  |
| `--role` | `ROLES...` | no |  |  |
| `--enabled` | `true \| false` | no |  |  |
| `--tag` | `TAGS...` | no |  |  |
| `--owner-user-id` | `OWNER_USER_ID` | no |  | Hand this app login to another orca user. |
| `--clear-owner` | `flag` | no | `false` | Take this app login away from its owner. |

## `orca accounts recover`

Manage recover

### `orca accounts recover create`

Record one of the recover of accounts by `id`.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no | `false` | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--id` | `ID` | yes |  |  |

## `orca accounts rotate`

Manage rotate

### `orca accounts rotate create`

Record one of the rotate of accounts by `id`.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no | `false` | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--id` | `ID` | yes |  |  |

## `orca accounts rotations`

Manage rotations

### `orca accounts rotations list`

List the rotations of one of accounts by `id`, paged.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--id` | `ID` | yes |  |  |
| `--cursor` | `CURSOR` | no |  | Cursor from the previous page's `nextCursor`; omit for the first page. |
| `--limit` | `LIMIT` | no |  | Rows per page, 1 to 200; 50 when omitted. |

## `orca accounts unbind`

Manage unbind

### `orca accounts unbind create`

Record one of the unbind of accounts by `id`.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no | `false` | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--id` | `ID` | yes |  |  |
| `--consumer-unit-id` | `CONSUMER_UNIT_ID` | yes |  |  |
| `--setting` | `SETTING` | yes |  |  |

## `orca accounts verify`

Manage verify

### `orca accounts verify create`

Record one of the verify of accounts by `id`.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no | `false` | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--id` | `ID` | yes |  |  |

## `orca accounts watch`

Stream every change to the rows a query matches, as it happens.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--cursor` | `CURSOR` | no |  | Cursor from the previous page's `nextCursor`; omit for the first page. |
| `--limit` | `LIMIT` | no |  | Rows per page, 1 to 200; 50 when omitted. |
| `--q` | `Q` | no |  | Server-side search text. |
| `--unit-id` | `UNIT_ID` | no |  |  |
| `--provider` | `PROVIDER` | no |  |  |
| `--sort` | `name \| provider` | no |  | The resource's sort key. |
| `--dir` | `asc \| desc` | no | `asc` |  |

## Example

```sh
orca accounts bulk-patch
```
