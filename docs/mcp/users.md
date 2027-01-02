# users

## `users_bootstrap_create`

Record one of the bootstrap of users by `id`.

REST: `POST /v1/users/{id}/bootstrap` (`users_bootstrap_create`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `email` | `string or null` | no |  |
| `id` | `string (uuid)` | yes |  |
| `invite` | `string or null or object` | no |  |
| `password` | `string or null or object` | no | Required unless redeeming an invite. |
| `token` | `string or null or object` | no | The token from `<state>/bootstrap-token`; required while no user exists. |
| `username` | `string` | yes |  |

### Output (`Mutation_for_OrcaUser`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `OrcaUser` | no | A person who signs in to orca: their role, state, tokens and profiles. An invite is a user in the `invited` state. |

## `users_bulk_patch`

Plan a PATCH of every users a filter matches, then apply the plan by `planId`.

REST: `PATCH /v1/users` (`users_bulk_patch`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `changes` | `UserChanges or null` | no | The fields to set on every matched row; needed to plan. |
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `filter` | `BulkFilter_for_UserFilter` | no | Which rows a bulk PATCH matches: the resource's typed filter, or every row with `all`. |
| `maxConcurrent` | `integer or null` | no | The most rows patched at once; 8 when omitted, and never more than 8. |
| `planId` | `string or null` | no | Apply this plan; the filter and changes are taken from it. |

### Output (`Mutation_for_BulkResult_for_OrcaUser`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `BulkResult_for_OrcaUser` | no | The result of applying a bulk PATCH plan: every frozen row, in the order it ran. |

## `users_create`

Create users; `dryRun` returns the plan.

REST: `POST /v1/users` (`users_create`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `deviceAccess` | `DeviceAccess or null` | no | Device access an invitee is meant to get. |
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `email` | `string or null` | no | The user's email; on an invite, an email or E.164 phone number to deliver the link to. |
| `expiresIn` | `string or null` | no | An invite's lifetime as `<n>h` or `<n>d`, at most 30d; 7d when omitted. |
| `invite` | `string or null or object` | no | Sign up with this invite token instead of a password; needs no caller. |
| `maxUses` | `integer or null` | no | How many accounts an invite can create, 1 to 100; 1 when omitted. |
| `note` | `string or null` | no | An invite's private note for admins. |
| `password` | `string or null or object` | no | Required for an `active` user. Write-only: it is never returned. |
| `role` | `RoleName` | yes | One of: `any`, `read`, `read-only`, `member`, `user`, `admin`, `super-admin`. |
| `state` | `UserState or null` | no | `invited` when omitted, or `active`. One of: `invited`, `active`, `disabled`, `unknown`. |
| `username` | `string or null` | no | Required for an `active` user. |

### Output (`Mutation_for_OrcaUser`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `OrcaUser` | no | A person who signs in to orca: their role, state, tokens and profiles. An invite is a user in the `invited` state. |

## `users_credentials_create`

Record one of the credentials of users by `id`.

REST: `POST /v1/users/{id}/credentials` (`users_credentials_create`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `accountId` | `string (uuid)` | yes |  |
| `action` | `CredentialAction` | yes | `reveal` returns the value; `rotate` stores, applies and verifies a new one and returns it once. One of: `reveal`, `rotate`. |
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `id` | `string (uuid)` | yes |  |

### Output (`Mutation_for_UserCredential`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `UserCredential` | no | An app login's credential, shown to the person who owns it. It needs a fresh step-up and second factor on the session. |

## `users_delete`

Delete users; `dryRun` returns the plan.

REST: `DELETE /v1/users/{id}` (`users_delete`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `id` | `string (uuid)` | yes |  |

### Output (`Mutation_for_OrcaUser`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `OrcaUser` | no | A person who signs in to orca: their role, state, tokens and profiles. An invite is a user in the `invited` state. |

## `users_get`

Read users.

REST: `GET /v1/users/{id}` (`users_get`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `id` | `string (uuid)` | yes |  |

### Output (`OrcaUser`)

| Field | Type | Required | Description |
|---|---|---|---|
| `createdAt` | `Timestamp` | yes | UTC instant as an RFC 3339 string. |
| `email` | `string or null` | no |  |
| `id` | `string (uuid)` | yes |  |
| `invite` | `UserInvite or null` | no | Present while `state` is `invited`. |
| `profiles` | `UserProfile[]` | no |  |
| `provisioning` | `UserProvisioning or null` | no | What an invite sign-up set up: the identity and the passkey setup link. Returned only by that create. |
| `role` | `RoleName` | yes | One of: `any`, `read`, `read-only`, `member`, `user`, `admin`, `super-admin`. |
| `state` | `UserState` | yes | Where a user is: invited and not signed up yet, active, or disabled. One of: `invited`, `active`, `disabled`, `unknown`. |
| `tokens` | `UserToken[]` | no |  |
| `username` | `string` | yes | The sign-in name; empty for an invite. |

## `users_list`

List users: paged, searchable, filterable and sortable.

REST: `GET /v1/users` (`users_list`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `cursor` | `string or null` | no | Cursor from the previous page's `nextCursor`; omit for the first page. |
| `filter` | `UserFilter` | no | The resource's typed filter. |
| `limit` | `integer or null` | no | Rows per page, 1 to 200; 50 when omitted. |
| `q` | `string or null` | no | Server-side search text. |
| `sort` | `Sort_for_UserSortKey or null` | no |  |

### Output (`Page_for_OrcaUser`)

| Field | Type | Required | Description |
|---|---|---|---|
| `findings` | `Finding[]` | no | Findings about the collection as a whole, such as a provider that could not be read; per-item findings stay on each item. |
| `items` | `OrcaUser[]` | yes | Rows for this page (already limited to the effective page size). |
| `nextCursor` | `string or null` | no | Opaque cursor for the next page, or `None` if this is the last page. |
| `total` | `integer or null` | no | Total number of rows across all pages, when cheap to compute (in-memory lists). `None` when the source can't count without scanning. |

## `users_passkeys_create`

Record one of the passkeys of users by `id`.

REST: `POST /v1/users/{id}/passkeys` (`users_passkeys_create`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `action` | `PasskeyAction` | yes | `register` adds a passkey in two phases; `delete` removes one; a `suspect` passkey is deleted and registered again. One of: `register`, `delete`. |
| `ceremony` | `string or null` | no | The ceremony `begin` returned; `finish` only. |
| `credential` | `PasskeyCredential or null` | no | The browser's reply; `finish` only. |
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `id` | `string (uuid)` | yes |  |
| `name` | `string or null` | no | At most 64 characters; `register` `begin` only. |
| `passkeyId` | `string or null` | no | The passkey to delete. |
| `phase` | `PasskeyPhase or null` | no | `register` only. One of: `begin`, `finish`. |

### Output (`Mutation_for_PasskeyChange`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `PasskeyChange` | no | What a passkey action did. |

## `users_passkeys_list`

List the passkeys of one of users by `id`, paged.

REST: `GET /v1/users/{id}/passkeys` (`users_passkeys_list`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `cursor` | `string or null` | no | Cursor from the previous page's `nextCursor`; omit for the first page. |
| `id` | `string (uuid)` | yes |  |
| `limit` | `integer or null` | no | Rows per page, 1 to 200; 50 when omitted. |

### Output (`Page_for_UserPasskey`)

| Field | Type | Required | Description |
|---|---|---|---|
| `findings` | `Finding[]` | no | Findings about the collection as a whole, such as a provider that could not be read; per-item findings stay on each item. |
| `items` | `UserPasskey[]` | yes | Rows for this page (already limited to the effective page size). |
| `nextCursor` | `string or null` | no | Opaque cursor for the next page, or `None` if this is the last page. |
| `total` | `integer or null` | no | Total number of rows across all pages, when cheap to compute (in-memory lists). `None` when the source can't count without scanning. |

## `users_password_create`

Record one of the password of users by `id`.

REST: `POST /v1/users/{id}/password` (`users_password_create`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `id` | `string (uuid)` | yes |  |
| `password` | `string or object` | yes | At least 8 characters. Write-only: it is never returned. |
| `revokeSessions` | `boolean` | no | Revoke every session the user holds. Defaults to true. |

### Output (`Mutation_for_UserPasswordReset`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `UserPasswordReset` | no | A reset password and the sessions it ended. |

## `users_patch`

Set fields of users; `dryRun` returns the plan.

REST: `PATCH /v1/users/{id}` (`users_patch`)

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

### Output (`Mutation_for_OrcaUser`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `OrcaUser` | no | A person who signs in to orca: their role, state, tokens and profiles. An invite is a user in the `invited` state. |

## `users_recovery_codes_create`

Record one of the recovery_codes of users by `id`.

REST: `POST /v1/users/{id}/recovery_codes` (`users_recovery_codes_create`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `id` | `string (uuid)` | yes |  |

### Output (`Mutation_for_UserRecoveryCodes`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `UserRecoveryCodes` | no | A fresh set of recovery codes, returned once. Each signs a second factor in once; the new set replaces every earlier code. |

## `users_second_factor_create`

Record one of the second_factor of users by `id`.

REST: `POST /v1/users/{id}/second_factor` (`users_second_factor_create`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `action` | `SecondFactorAction` | yes | `enroll` starts a TOTP enrollment and returns its secret once; `confirm` finishes it with a code; `delete` removes it, with a code. One of: `enroll`, `confirm`, `delete`. |
| `code` | `string or null or object` | no | A current code from the authenticator; `confirm` and `delete` need it. |
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `id` | `string (uuid)` | yes |  |

### Output (`Mutation_for_UserSecondFactor`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `UserSecondFactor` | no | Your TOTP second factor (RFC 6238: SHA-1, 6 digits, 30 seconds). The secret is returned once, by `enroll`. |

## `users_tokens_create`

Record one of the tokens of users by `id`.

REST: `POST /v1/users/{id}/tokens` (`users_tokens_create`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `canMutate` | `boolean` | no | Let a `read` token run data writes. |
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `expiresInDays` | `integer or null` | no | Days until it expires; it never expires when omitted. |
| `id` | `string (uuid)` | yes |  |
| `name` | `string` | yes | A label unique on this host, e.g. `ci-runner`. |
| `reason` | `string` | yes | Why the token is minted; recorded in the audit log. |
| `role` | `RoleName` | yes | `super-admin`, `admin` or `read`; never above the user's role. One of: `any`, `read`, `read-only`, `member`, `user`, `admin`, `super-admin`. |

### Output (`Mutation_for_UserTokenSecret`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `UserTokenSecret` | no | A minted token and its secret, returned once. |
