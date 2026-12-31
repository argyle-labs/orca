# users

## `users_bulk_patch`

Plan a PATCH of every users a filter matches, then apply the plan by `planId`.

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `changes` | `UserChanges or null` | no | The fields to set on every matched row; needed to plan. |
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `filter` | `BulkFilter_for_UserFilter` | no | Which rows a bulk PATCH matches: the resource's typed filter, or every row with `all`. |
| `maxConcurrent` | `integer or null` | no | The most rows patched at once; 8 when omitted, and never more than 8. |
| `planId` | `string or null` | no | Apply this plan; the filter and changes are taken from it. |

## `users_create`

Create users; `dryRun` returns the plan.

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `deviceAccess` | `DeviceAccess or null` | no | Device access an invitee is meant to get. |
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `email` | `string or null` | no | The user's email; on an invite, an email or E.164 phone number to deliver the link to. |
| `expiresIn` | `string or null` | no | An invite's lifetime as `<n>h` or `<n>d`, at most 30d; 7d when omitted. |
| `maxUses` | `integer or null` | no | How many accounts an invite can create, 1 to 100; 1 when omitted. |
| `note` | `string or null` | no | An invite's private note for admins. |
| `password` | `string or null or object` | no | Required for an `active` user. Write-only: it is never returned. |
| `role` | `RoleName` | yes | One of: `any`, `read`, `read-only`, `member`, `user`, `admin`, `super-admin`. |
| `state` | `UserState or null` | no | `invited` when omitted, or `active`. One of: `invited`, `active`, `disabled`, `unknown`. |
| `username` | `string or null` | no | Required for an `active` user. |

## `users_delete`

Delete users; `dryRun` returns the plan.

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `id` | `string (uuid)` | yes |  |

## `users_get`

Read users.

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `id` | `string (uuid)` | yes |  |

## `users_list`

List users: paged, searchable, filterable and sortable.

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `cursor` | `string or null` | no | Cursor from the previous page's `nextCursor`; omit for the first page. |
| `filter` | `UserFilter` | no | The resource's typed filter. |
| `limit` | `integer or null` | no | Rows per page, 1 to 200; 50 when omitted. |
| `q` | `string or null` | no | Server-side search text. |
| `sort` | `Sort_for_UserSortKey or null` | no |  |

## `users_patch`

Set fields of users; `dryRun` returns the plan.

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `email` | `string or null` | no | The email; an empty value removes it. |
| `id` | `string (uuid)` | yes |  |
| `profiles` | `array or null` | no | Every profile the user is given access to; replaces the current grants. Owned profiles are untouched. |
| `role` | `RoleName or null` | no | One of: `any`, `read`, `read-only`, `member`, `user`, `admin`, `super-admin`. |
| `state` | `UserState or null` | no | `active` or `disabled`. One of: `invited`, `active`, `disabled`, `unknown`. |
| `tokens` | `array or null` | no | Every token the user keeps, by id; the tokens left out are revoked. |

## `users_tokens_create`

Record one of the tokens of users by `id`.

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `canMutate` | `boolean` | no | Let a `read` token run data writes. |
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `expiresInDays` | `integer or null` | no | Days until it expires; it never expires when omitted. |
| `id` | `string (uuid)` | yes |  |
| `name` | `string` | yes | A label unique on this host, e.g. `ci-runner`. |
| `role` | `RoleName` | yes | `super-admin`, `admin` or `read`; never above the user's role. One of: `any`, `read`, `read-only`, `member`, `user`, `admin`, `super-admin`. |
