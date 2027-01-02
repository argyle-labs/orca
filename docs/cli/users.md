# `orca users`

Manage users

## `orca users bootstrap`

Manage bootstrap

### `orca users bootstrap create`

Record one of the bootstrap of users by `id`.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no | `false` | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--id` | `ID` | yes |  |  |
| `--token` | `TOKEN` | no |  | The token from `<state>/bootstrap-token`; required while no user exists. |
| `--username` | `USERNAME` | yes |  |  |
| `--password` | `PASSWORD` | no |  | Required unless redeeming an invite. |
| `--email` | `EMAIL` | no |  |  |
| `--invite` | `INVITE` | no |  |  |
| `--password-stdin` | `flag` | no | `false` | Read this value from stdin, keeping it out of argv; preferred. |

## `orca users bulk-patch`

Plan a PATCH of every users a filter matches, then apply the plan by `planId`.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no | `false` | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--username` | `USERNAME` | no |  |  |
| `--role` | `any \| read \| read-only \| member \| user \| admin \| super-admin` | no |  |  |
| `--state` | `invited \| active \| disabled \| unknown` | no |  |  |
| `--all` | `flag` | no | `false` | Match every row; required when no filter field is set. |
| `--changes` | `CHANGES` | no |  | The fields to set on every matched row; needed to plan. |
| `--plan-id` | `PLAN_ID` | no |  | Apply this plan; the filter and changes are taken from it. |
| `--max-concurrent` | `MAX_CONCURRENT` | no |  | The most rows patched at once; 8 when omitted, and never more than 8. |

## `orca users create`

Create users; `dryRun` returns the plan.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no | `false` | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--role` | `any \| read \| read-only \| member \| user \| admin \| super-admin` | yes |  |  |
| `--state` | `invited \| active \| disabled \| unknown` | no |  | `invited` when omitted, or `active`. |
| `--username` | `USERNAME` | no |  | Required for an `active` user. |
| `--password` | `PASSWORD` | no |  | Required for an `active` user. Write-only: it is never returned. |
| `--email` | `EMAIL` | no |  | The user's email; on an invite, an email or E.164 phone number to deliver the link to. |
| `--note` | `NOTE` | no |  | An invite's private note for admins. |
| `--expires-in` | `EXPIRES_IN` | no |  | An invite's lifetime as `<n>h` or `<n>d`, at most 30d; 7d when omitted. |
| `--max-uses` | `MAX_USES` | no |  | How many accounts an invite can create, 1 to 100; 1 when omitted. |
| `--device-access` | `DEVICE_ACCESS` | no |  | Device access an invitee is meant to get. |
| `--invite` | `INVITE` | no |  | Sign up with this invite token instead of a password; needs no caller. |
| `--password-stdin` | `flag` | no | `false` | Read this value from stdin, keeping it out of argv; preferred. |

## `orca users credentials`

Manage credentials

### `orca users credentials create`

Record one of the credentials of users by `id`.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no | `false` | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--id` | `ID` | yes |  |  |
| `--account-id` | `ACCOUNT_ID` | yes |  |  |
| `--action` | `reveal \| rotate` | yes |  |  |

## `orca users delete`

Delete users; `dryRun` returns the plan.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no | `false` | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--id` | `ID` | yes |  |  |

## `orca users get`

Read users.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--id` | `ID` | yes |  |  |

## `orca users list`

List users: paged, searchable, filterable and sortable.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--cursor` | `CURSOR` | no |  | Cursor from the previous page's `nextCursor`; omit for the first page. |
| `--limit` | `LIMIT` | no |  | Rows per page, 1 to 200; 50 when omitted. |
| `--q` | `Q` | no |  | Server-side search text. |
| `--username` | `USERNAME` | no |  |  |
| `--role` | `any \| read \| read-only \| member \| user \| admin \| super-admin` | no |  |  |
| `--state` | `invited \| active \| disabled \| unknown` | no |  |  |
| `--sort` | `username \| role \| state \| created-at` | no |  | The resource's sort key. |
| `--dir` | `asc \| desc` | no | `asc` |  |

## `orca users passkeys`

Manage passkeys

### `orca users passkeys create`

Record one of the passkeys of users by `id`.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no | `false` | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--id` | `ID` | yes |  |  |
| `--action` | `register \| delete` | yes |  |  |
| `--phase` | `begin \| finish` | no |  | `register` only. |
| `--name` | `NAME` | no |  | At most 64 characters; `register` `begin` only. |
| `--ceremony` | `CEREMONY` | no |  | The ceremony `begin` returned; `finish` only. |
| `--credential` | `CREDENTIAL` | no |  | The browser's reply; `finish` only. |
| `--passkey-id` | `PASSKEY_ID` | no |  | The passkey to delete. |

### `orca users passkeys list`

List the passkeys of one of users by `id`, paged.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--id` | `ID` | yes |  |  |
| `--cursor` | `CURSOR` | no |  | Cursor from the previous page's `nextCursor`; omit for the first page. |
| `--limit` | `LIMIT` | no |  | Rows per page, 1 to 200; 50 when omitted. |

## `orca users password`

Manage password

### `orca users password create`

Record one of the password of users by `id`.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no | `false` | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--id` | `ID` | yes |  |  |
| `--password` | `PASSWORD` | yes |  | At least 8 characters. Write-only: it is never returned. |
| `--revoke-sessions` | `true \| false` | no | `true` | Revoke every session the user holds. Defaults to true. |
| `--password-stdin` | `flag` | no | `false` | Read this value from stdin, keeping it out of argv; preferred. |

## `orca users patch`

Set fields of users; `dryRun` returns the plan.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no | `false` | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--id` | `ID` | yes |  |  |
| `--role` | `any \| read \| read-only \| member \| user \| admin \| super-admin` | no |  |  |
| `--state` | `invited \| active \| disabled \| unknown` | no |  | `active` or `disabled`. |
| `--email` | `EMAIL` | no |  | The email; an empty value removes it. |
| `--token` | `TOKENS...` | no |  | Every token the user keeps, by id; the tokens left out are revoked. |
| `--profile` | `PROFILES...` | no |  | Every profile the user is given access to; replaces the current grants. Owned profiles are untouched. |

## `orca users recovery_codes`

Manage recovery_codes

### `orca users recovery_codes create`

Record one of the recovery_codes of users by `id`.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no | `false` | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--id` | `ID` | yes |  |  |

## `orca users second_factor`

Manage second_factor

### `orca users second_factor create`

Record one of the second_factor of users by `id`.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no | `false` | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--id` | `ID` | yes |  |  |
| `--action` | `enroll \| confirm \| delete` | yes |  |  |
| `--code` | `CODE` | no |  | A current code from the authenticator; `confirm` and `delete` need it. |

## `orca users tokens`

Manage tokens

### `orca users tokens create`

Record one of the tokens of users by `id`.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no | `false` | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--id` | `ID` | yes |  |  |
| `--name` | `NAME` | yes |  | A label unique on this host, e.g. `ci-runner`. |
| `--role` | `any \| read \| read-only \| member \| user \| admin \| super-admin` | yes |  | `super-admin`, `admin` or `read`; never above the user's role. |
| `--expires-in-days` | `EXPIRES_IN_DAYS` | no |  | Days until it expires; it never expires when omitted. |
| `--can-mutate` | `flag` | no | `false` | Let a `read` token run data writes. |
| `--reason` | `REASON` | yes |  | Why the token is minted; recorded in the audit log. |

## `orca users watch`

Stream every change to the rows a query matches, as it happens.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--cursor` | `CURSOR` | no |  | Cursor from the previous page's `nextCursor`; omit for the first page. |
| `--limit` | `LIMIT` | no |  | Rows per page, 1 to 200; 50 when omitted. |
| `--q` | `Q` | no |  | Server-side search text. |
| `--username` | `USERNAME` | no |  |  |
| `--role` | `any \| read \| read-only \| member \| user \| admin \| super-admin` | no |  |  |
| `--state` | `invited \| active \| disabled \| unknown` | no |  |  |
| `--sort` | `username \| role \| state \| created-at` | no |  | The resource's sort key. |
| `--dir` | `asc \| desc` | no | `asc` |  |

## Example

```sh
orca users bootstrap create --id <ID> --username <USERNAME>
```
