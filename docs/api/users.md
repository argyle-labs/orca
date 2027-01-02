# users

A person who signs in to orca: their role, state, tokens and profiles. An invite is a user in the `invited` state.

## Operations

### `users_list`

List users: paged, searchable, filterable and sortable.

| Method | Path | Operation | Needs |
|---|---|---|---|
| `GET` | `/v1/users` | `users_list` | — |

#### Parameters

| Name | In | Type | Required | Description |
|---|---|---|---|---|
| `cursor` | query | `string or null` | no | Cursor from the previous page's `nextCursor`; omit for the first page. |
| `limit` | query | `integer or null` | no | Rows per page, 1 to 200; 50 when omitted. |
| `q` | query | `string or null` | no | Server-side search text. |
| `filter` | query | `object` | no | Which users a list returns. |
| `sort` | query | `Sort_for_UserSortKey or null` | no |  |
| `watch` | query | `boolean` | no |  |

#### Response 200 (`Page_for_OrcaUser`)

| Field | Type | Required | Description |
|---|---|---|---|
| `findings` | `Finding[]` | no | Findings about the collection as a whole, such as a provider that could not be read; per-item findings stay on each item. |
| `items` | `OrcaUser[]` | yes | Rows for this page (already limited to the effective page size). |
| `nextCursor` | `string or null` | no | Opaque cursor for the next page, or `None` if this is the last page. |
| `total` | `integer or null` | no | Total number of rows across all pages, when cheap to compute (in-memory lists). `None` when the source can't count without scanning. |

#### Errors

| Status | Description | Type |
|---|---|---|
| `101` | With `watch=true`, a WebSocket; each text message is one of these frames. Close code 4401 means the session is no longer valid: sign in again. | `Change_for_OrcaUser` |
| `4XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |
| `5XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |

### `users_create`

Create users; `dryRun` returns the plan.

| Method | Path | Operation | Needs |
|---|---|---|---|
| `POST` | `/v1/users` | `users_create` | — |

#### Parameters

| Name | In | Type | Required | Description |
|---|---|---|---|---|
| `dryRun` | query | `boolean` | no |  |

#### Request (`UserDraft`)

| Field | Type | Required | Description |
|---|---|---|---|
| `deviceAccess` | `DeviceAccess or null` | no | Device access an invitee is meant to get. |
| `email` | `string or null` | no | The user's email; on an invite, an email or E.164 phone number to deliver the link to. |
| `expiresIn` | `string or null` | no | An invite's lifetime as `<n>h` or `<n>d`, at most 30d; 7d when omitted. |
| `invite` | `string or null` | no | Sign up with this invite token instead of a password; needs no caller. |
| `maxUses` | `integer or null` | no | How many accounts an invite can create, 1 to 100; 1 when omitted. |
| `note` | `string or null` | no | An invite's private note for admins. |
| `password` | `string or null` | no | Required for an `active` user. Write-only: it is never returned. |
| `role` | `RoleName` | yes | One of: `any`, `read`, `read-only`, `member`, `user`, `admin`, `super-admin`. |
| `state` | `UserState or null` | no | `invited` when omitted, or `active`. One of: `invited`, `active`, `disabled`, `unknown`. |
| `username` | `string or null` | no | Required for an `active` user. |

#### Response 200 (`Mutation_for_OrcaUser`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `OrcaUser` | no | A person who signs in to orca: their role, state, tokens and profiles. An invite is a user in the `invited` state. |

#### Errors

| Status | Description | Type |
|---|---|---|
| `4XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |
| `5XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |

### `users_bulk_patch`

Plan a PATCH of every users a filter matches, then apply the plan by `planId`.

| Method | Path | Operation | Needs |
|---|---|---|---|
| `PATCH` | `/v1/users` | `users_bulk_patch` | step-up |

#### Parameters

| Name | In | Type | Required | Description |
|---|---|---|---|---|
| `dryRun` | query | `boolean` | no |  |

#### Request (`BulkPatchArgs_for_UserFilter_and_UserChanges_changes`)

| Field | Type | Required | Description |
|---|---|---|---|
| `changes` | `UserChanges or null` | no | The fields to set on every matched row; needed to plan. |
| `filter` | `BulkFilter_for_UserFilter` | no | Which rows a bulk PATCH matches: the resource's typed filter, or every row with `all`. |
| `maxConcurrent` | `integer or null` | no | The most rows patched at once; 8 when omitted, and never more than 8. |
| `planId` | `string or null` | no | Apply this plan; the filter and changes are taken from it. |

#### Response 200 (`Mutation_for_BulkResult_for_OrcaUser`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `BulkResult_for_OrcaUser` | no | The result of applying a bulk PATCH plan: every frozen row, in the order it ran. |

#### Errors

| Status | Description | Type |
|---|---|---|
| `4XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |
| `5XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |

### `users_get`

Read users.

| Method | Path | Operation | Needs |
|---|---|---|---|
| `GET` | `/v1/users/{id}` | `users_get` | — |

#### Parameters

| Name | In | Type | Required | Description |
|---|---|---|---|---|
| `id` | path | `string` | yes |  |
| `watch` | query | `boolean` | no |  |

#### Response 200 (`OrcaUser`)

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

#### Errors

| Status | Description | Type |
|---|---|---|
| `101` | With `watch=true`, a WebSocket; each text message is one of these frames. Close code 4401 means the session is no longer valid: sign in again. | `Change_for_OrcaUser` |
| `4XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |
| `5XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |

### `users_patch`

Set fields of users; `dryRun` returns the plan.

| Method | Path | Operation | Needs |
|---|---|---|---|
| `PATCH` | `/v1/users/{id}` | `users_patch` | step-up |

#### Parameters

| Name | In | Type | Required | Description |
|---|---|---|---|---|
| `id` | path | `string` | yes |  |
| `dryRun` | query | `boolean` | no |  |

#### Request (`PatchArgs_for_UserKey_and_UserChanges_changes`)

| Field | Type | Required | Description |
|---|---|---|---|
| `email` | `string or null` | no | The email; an empty value removes it. |
| `profiles` | `array or null` | no | Every profile the user is given access to; replaces the current grants. Owned profiles are untouched. |
| `role` | `RoleName or null` | no | One of: `any`, `read`, `read-only`, `member`, `user`, `admin`, `super-admin`. |
| `state` | `UserState or null` | no | `active` or `disabled`. One of: `invited`, `active`, `disabled`, `unknown`. |
| `tokens` | `array or null` | no | Every token the user keeps, by id; the tokens left out are revoked. |

#### Response 200 (`Mutation_for_OrcaUser`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `OrcaUser` | no | A person who signs in to orca: their role, state, tokens and profiles. An invite is a user in the `invited` state. |

#### Errors

| Status | Description | Type |
|---|---|---|
| `4XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |
| `5XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |

### `users_delete`

Delete users; `dryRun` returns the plan.

| Method | Path | Operation | Needs |
|---|---|---|---|
| `DELETE` | `/v1/users/{id}` | `users_delete` | step-up |

#### Parameters

| Name | In | Type | Required | Description |
|---|---|---|---|---|
| `id` | path | `string` | yes |  |
| `dryRun` | query | `boolean` | no |  |

#### Response 200 (`Mutation_for_OrcaUser`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `OrcaUser` | no | A person who signs in to orca: their role, state, tokens and profiles. An invite is a user in the `invited` state. |

#### Errors

| Status | Description | Type |
|---|---|---|
| `4XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |
| `5XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |

### `users_bootstrap_create`

Record one of the bootstrap of users by `id`.

| Method | Path | Operation | Needs |
|---|---|---|---|
| `POST` | `/v1/users/{id}/bootstrap` | `users_bootstrap_create` | — |

#### Parameters

| Name | In | Type | Required | Description |
|---|---|---|---|---|
| `id` | path | `string` | yes |  |
| `dryRun` | query | `boolean` | no |  |

#### Request (`PostArgs_for_UserKey_and_BootstrapDraft`)

| Field | Type | Required | Description |
|---|---|---|---|
| `email` | `string or null` | no |  |
| `id` | `string (uuid)` | yes |  |
| `invite` | `string or null` | no |  |
| `password` | `string or null` | no | Required unless redeeming an invite. |
| `token` | `string or null` | no | The token from `<state>/bootstrap-token`; required while no user exists. |
| `username` | `string` | yes |  |

#### Response 200 (`Mutation_for_OrcaUser`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `OrcaUser` | no | A person who signs in to orca: their role, state, tokens and profiles. An invite is a user in the `invited` state. |

#### Errors

| Status | Description | Type |
|---|---|---|
| `4XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |
| `5XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |

### `users_credentials_create`

Record one of the credentials of users by `id`.

| Method | Path | Operation | Needs |
|---|---|---|---|
| `POST` | `/v1/users/{id}/credentials` | `users_credentials_create` | step-up and second factor |

#### Parameters

| Name | In | Type | Required | Description |
|---|---|---|---|---|
| `id` | path | `string` | yes |  |
| `dryRun` | query | `boolean` | no |  |

#### Request (`PostArgs_for_UserKey_and_CredentialBody`)

| Field | Type | Required | Description |
|---|---|---|---|
| `accountId` | `string (uuid)` | yes |  |
| `action` | `CredentialAction` | yes | `reveal` returns the value; `rotate` stores, applies and verifies a new one and returns it once. One of: `reveal`, `rotate`. |
| `id` | `string (uuid)` | yes |  |

#### Response 200 (`Mutation_for_UserCredential`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `UserCredential` | no | An app login's credential, shown to the person who owns it. It needs a fresh step-up and second factor on the session. |

#### Errors

| Status | Description | Type |
|---|---|---|
| `4XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |
| `5XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |

### `users_passkeys_list`

List the passkeys of one of users by `id`, paged.

| Method | Path | Operation | Needs |
|---|---|---|---|
| `GET` | `/v1/users/{id}/passkeys` | `users_passkeys_list` | — |

#### Parameters

| Name | In | Type | Required | Description |
|---|---|---|---|---|
| `id` | path | `string` | yes |  |
| `cursor` | query | `string or null` | no | Cursor from the previous page's `nextCursor`; omit for the first page. |
| `limit` | query | `integer or null` | no | Rows per page, 1 to 200; 50 when omitted. |

#### Response 200 (`Page_for_UserPasskey`)

| Field | Type | Required | Description |
|---|---|---|---|
| `findings` | `Finding[]` | no | Findings about the collection as a whole, such as a provider that could not be read; per-item findings stay on each item. |
| `items` | `UserPasskey[]` | yes | Rows for this page (already limited to the effective page size). |
| `nextCursor` | `string or null` | no | Opaque cursor for the next page, or `None` if this is the last page. |
| `total` | `integer or null` | no | Total number of rows across all pages, when cheap to compute (in-memory lists). `None` when the source can't count without scanning. |

#### Errors

| Status | Description | Type |
|---|---|---|
| `4XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |
| `5XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |

### `users_passkeys_create`

Record one of the passkeys of users by `id`.

| Method | Path | Operation | Needs |
|---|---|---|---|
| `POST` | `/v1/users/{id}/passkeys` | `users_passkeys_create` | step-up |

#### Parameters

| Name | In | Type | Required | Description |
|---|---|---|---|---|
| `id` | path | `string` | yes |  |
| `dryRun` | query | `boolean` | no |  |

#### Request (`PostArgs_for_UserKey_and_PasskeyBody`)

| Field | Type | Required | Description |
|---|---|---|---|
| `action` | `PasskeyAction` | yes | `register` adds a passkey in two phases; `delete` removes one; a `suspect` passkey is deleted and registered again. One of: `register`, `delete`. |
| `ceremony` | `string or null` | no | The ceremony `begin` returned; `finish` only. |
| `credential` | `PasskeyCredential or null` | no | The browser's reply; `finish` only. |
| `id` | `string (uuid)` | yes |  |
| `name` | `string or null` | no | At most 64 characters; `register` `begin` only. |
| `passkeyId` | `string or null` | no | The passkey to delete. |
| `phase` | `PasskeyPhase or null` | no | `register` only. One of: `begin`, `finish`. |

#### Response 200 (`Mutation_for_PasskeyChange`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `PasskeyChange` | no | What a passkey action did. |

#### Errors

| Status | Description | Type |
|---|---|---|
| `4XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |
| `5XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |

### `users_password_create`

Record one of the password of users by `id`.

| Method | Path | Operation | Needs |
|---|---|---|---|
| `POST` | `/v1/users/{id}/password` | `users_password_create` | step-up and second factor |

#### Parameters

| Name | In | Type | Required | Description |
|---|---|---|---|---|
| `id` | path | `string` | yes |  |
| `dryRun` | query | `boolean` | no |  |

#### Request (`PostArgs_for_UserKey_and_UserPasswordBody`)

| Field | Type | Required | Description |
|---|---|---|---|
| `id` | `string (uuid)` | yes |  |
| `password` | `string` | yes | At least 8 characters. Write-only: it is never returned. |
| `revokeSessions` | `boolean` | no | Revoke every session the user holds. Defaults to true. |

#### Response 200 (`Mutation_for_UserPasswordReset`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `UserPasswordReset` | no | A reset password and the sessions it ended. |

#### Errors

| Status | Description | Type |
|---|---|---|
| `4XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |
| `5XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |

### `users_recovery_codes_create`

Record one of the recovery_codes of users by `id`.

| Method | Path | Operation | Needs |
|---|---|---|---|
| `POST` | `/v1/users/{id}/recovery_codes` | `users_recovery_codes_create` | step-up |

#### Parameters

| Name | In | Type | Required | Description |
|---|---|---|---|---|
| `id` | path | `string` | yes |  |
| `dryRun` | query | `boolean` | no |  |

#### Request (`PostArgs_for_UserKey_and_Singleton`)

| Field | Type | Required | Description |
|---|---|---|---|
| `id` | `string (uuid)` | yes |  |

#### Response 200 (`Mutation_for_UserRecoveryCodes`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `UserRecoveryCodes` | no | A fresh set of recovery codes, returned once. Each signs a second factor in once; the new set replaces every earlier code. |

#### Errors

| Status | Description | Type |
|---|---|---|
| `4XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |
| `5XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |

### `users_second_factor_create`

Record one of the second_factor of users by `id`.

| Method | Path | Operation | Needs |
|---|---|---|---|
| `POST` | `/v1/users/{id}/second_factor` | `users_second_factor_create` | step-up |

#### Parameters

| Name | In | Type | Required | Description |
|---|---|---|---|---|
| `id` | path | `string` | yes |  |
| `dryRun` | query | `boolean` | no |  |

#### Request (`PostArgs_for_UserKey_and_SecondFactorBody`)

| Field | Type | Required | Description |
|---|---|---|---|
| `action` | `SecondFactorAction` | yes | `enroll` starts a TOTP enrollment and returns its secret once; `confirm` finishes it with a code; `delete` removes it, with a code. One of: `enroll`, `confirm`, `delete`. |
| `code` | `string or null` | no | A current code from the authenticator; `confirm` and `delete` need it. |
| `id` | `string (uuid)` | yes |  |

#### Response 200 (`Mutation_for_UserSecondFactor`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `UserSecondFactor` | no | Your TOTP second factor (RFC 6238: SHA-1, 6 digits, 30 seconds). The secret is returned once, by `enroll`. |

#### Errors

| Status | Description | Type |
|---|---|---|
| `4XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |
| `5XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |

### `users_tokens_create`

Record one of the tokens of users by `id`.

| Method | Path | Operation | Needs |
|---|---|---|---|
| `POST` | `/v1/users/{id}/tokens` | `users_tokens_create` | step-up and second factor |

#### Parameters

| Name | In | Type | Required | Description |
|---|---|---|---|---|
| `id` | path | `string` | yes |  |
| `dryRun` | query | `boolean` | no |  |

#### Request (`PostArgs_for_UserKey_and_UserTokenBody`)

| Field | Type | Required | Description |
|---|---|---|---|
| `canMutate` | `boolean` | no | Let a `read` token run data writes. |
| `expiresInDays` | `integer or null` | no | Days until it expires; it never expires when omitted. |
| `id` | `string (uuid)` | yes |  |
| `name` | `string` | yes | A label unique on this host, e.g. `ci-runner`. |
| `reason` | `string` | yes | Why the token is minted; recorded in the audit log. |
| `role` | `RoleName` | yes | `super-admin`, `admin` or `read`; never above the user's role. One of: `any`, `read`, `read-only`, `member`, `user`, `admin`, `super-admin`. |

#### Response 200 (`Mutation_for_UserTokenSecret`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `UserTokenSecret` | no | A minted token and its secret, returned once. |

#### Errors

| Status | Description | Type |
|---|---|---|
| `4XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |
| `5XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |

## Types

### `BulkFilter_for_UserFilter`

Which rows a bulk PATCH matches: the resource's typed filter, or every row with `all`.

| Field | Type | Required | Description |
|---|---|---|---|
| `all` | `boolean` | no | Match every row; required when no filter field is set. |
| `role` | `RoleName or null` | no | One of: `any`, `read`, `read-only`, `member`, `user`, `admin`, `super-admin`. |
| `state` | `UserState or null` | no | One of: `invited`, `active`, `disabled`, `unknown`. |
| `username` | `string or null` | no |  |

### `BulkResult_for_OrcaUser`

The result of applying a bulk PATCH plan: every frozen row, in the order it ran.

| Field | Type | Required | Description |
|---|---|---|---|
| `items` | `BulkItem_for_OrcaUser[]` | yes |  |

### `DeviceAccess`

Device access the invitee is meant to get through the `network.access` seam. Stored only: nothing is provisioned until that seam exists.

| Field | Type | Required | Description |
|---|---|---|---|
| `provider` | `string` | yes |  |
| `tags` | `string[]` | no |  |

### `ExecutionPlan`

What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes.

| Field | Type | Required | Description |
|---|---|---|---|
| `changes` | `PlannedChange[]` | no | The changes this verb would make. **Empty means "this verb has not implemented plan detail yet"**, NOT "nothing would change" — those are very different claims and a UI must not present the first as the second. `detailed` disambiguates them. |
| `confirmation` | `Confirmation` | no | What the operator must do before `activities.patch` runs the plan. |
| `detailed` | `boolean` | yes | Whether `changes` is a real enumeration. False = the generic gate response; the verb refused nothing, it simply cannot yet describe itself. |
| `dryRun` | `boolean` | yes | Always `true`. Nothing was changed. |
| `expiresAt` | `Timestamp or null` | no | When `activities.patch` starts answering `plan_expired`. |
| `howToExecute` | `string` | yes | How to actually apply it. |
| `inputs` | `JsonAny` | yes | The arguments as received, echoed so an operator can confirm the inputs before opting in, with every secret-shaped field redacted (the key is kept, the value replaced — see [`ExecutionPlan::generic`]). Free-form by nature — it is whatever this verb's Args are — which is what `JsonAny` is for. |
| `planId` | `string or null` | no | Pass to `activities.patch` to run exactly this plan. Absent when the plan was not recorded, e.g. on a nested call. |
| `reaches` | `string[]` | no | The api-surface ops applying the plan may call. |
| `refusals` | `PlanRefusal[]` | no |  |
| `replay` | `JsonAny or null` | no | The exact args `activities.patch` replays, for a verb that pins what it planned instead of deciding again. Absent means the call's own args. |
| `revision` | `string or null` | no | Fingerprint of the target's settable fields when it was planned; applying the plan refuses if they changed since. |
| `risk` | `Risk` | no | Ordered `Low < Medium < High`. Only `High` is ever declared explicitly; derivation never produces it. One of: `low`, `medium`, `high`. |
| `summary` | `string` | yes | One-line human summary of the intent. |
| `tool` | `string` | yes | Canonical `<domain>.<verb>` name of the tool that was planned. |

### `Finding`

One diagnosed condition, deduplicated by `(source, kind, subject)`. Stored as an alert that resolves in place once the condition clears.

| Field | Type | Required | Description |
|---|---|---|---|
| `cause` | `string` | yes |  |
| `detail` | `string` | no |  |
| `kind` | `FindingKind` | yes | What is wrong; one of the kinds its source declared. |
| `remediation` | `Remediation[]` | no | The ways out. An automatic one is applied by planning its tool and applying the plan with `activities.patch`. |
| `severity` | `DiagnosticSeverity` | yes | How serious a [`Finding`] is. Ordered least→most severe. One of: `ok`, `info`, `warn`, `crit`. |
| `source` | `string` | no |  |
| `subject` | `string` | yes |  |

### `PasskeyChange`

What a passkey action did.

| Field | Type | Required | Description |
|---|---|---|---|
| `challenge` | `PasskeyChallenge or null` | no |  |
| `deleted` | `boolean` | no |  |
| `passkey` | `UserPasskey or null` | no |  |

### `PasskeyCredential`

The browser's reply to `navigator.credentials.create` or `get`, as `PublicKeyCredential.toJSON()`.

| Field | Type | Required | Description |
|---|---|---|---|
| `rawId` | `string` | yes |  |
| `response` | `PasskeyResponse` | yes | The browser's `AuthenticatorResponse`, base64url fields as in `PublicKeyCredential.toJSON()`. |

### `UserChanges`

The user fields to set; every omitted field is left as it is.

| Field | Type | Required | Description |
|---|---|---|---|
| `email` | `string or null` | no | The email; an empty value removes it. |
| `profiles` | `array or null` | no | Every profile the user is given access to; replaces the current grants. Owned profiles are untouched. |
| `role` | `RoleName or null` | no | One of: `any`, `read`, `read-only`, `member`, `user`, `admin`, `super-admin`. |
| `state` | `UserState or null` | no | `active` or `disabled`. One of: `invited`, `active`, `disabled`, `unknown`. |
| `tokens` | `array or null` | no | Every token the user keeps, by id; the tokens left out are revoked. |

### `UserCredential`

An app login's credential, shown to the person who owns it. It needs a fresh step-up and second factor on the session.

| Field | Type | Required | Description |
|---|---|---|---|
| `accountId` | `string (uuid)` | yes |  |
| `failedStep` | `RotateStep or null` | no | One of: `store`, `apply_owner`, `apply_consumer`, `verify`, `recover`. |
| `reason` | `string or null` | no | Why a `rotate` failed; addresses are removed for a non-admin. |
| `status` | `RotateStatus or null` | no | How a `rotate` ended. One of: `planned`, `rotated`, `failed`, `rolled_back`, `rollback_incomplete`, `recovered`. |
| `username` | `string` | yes |  |
| `value` | `string or null` | no |  |

### `UserInvite`

The terms of an invite nobody has accepted yet.

| Field | Type | Required | Description |
|---|---|---|---|
| `deviceAccess` | `DeviceAccess or null` | no |  |
| `expiresAt` | `Timestamp` | yes | UTC instant as an RFC 3339 string. |
| `invitedBy` | `string` | yes |  |
| `link` | `string or null` | no | `<web.public_url>/signup#invite=<token>`; returned only by the create that makes the invite. |
| `maxUses` | `integer (uint32)` | yes |  |
| `note` | `string or null` | no |  |
| `sendTo` | `SendTo or null` | no |  |
| `uses` | `integer (uint32)` | yes |  |

### `UserPasskey`

A passkey of the user's.

| Field | Type | Required | Description |
|---|---|---|---|
| `backedUp` | `boolean` | yes | The authenticator says the passkey is synced. |
| `createdAt` | `Timestamp` | yes | UTC instant as an RFC 3339 string. |
| `id` | `string` | yes |  |
| `lastUsedAt` | `Timestamp or null` | no |  |
| `name` | `string` | yes |  |
| `suspect` | `boolean` | yes | Its signature counter did not grow, so it may be cloned; delete and register it again. |

### `UserPasswordReset`

A reset password and the sessions it ended.

| Field | Type | Required | Description |
|---|---|---|---|
| `sessionsRevoked` | `integer (uint)` | yes |  |
| `username` | `string` | yes |  |

### `UserProfile`

A profile the user owns or was given access to.

| Field | Type | Required | Description |
|---|---|---|---|
| `access` | `ProfileAccess` | yes | What a user may do in a profile. One of: `owner`, `collaborator`, `viewer`, `unknown`. |
| `name` | `string` | yes |  |
| `profileId` | `string` | yes |  |

### `UserProfileGrant`

Access to a profile given to a user.

| Field | Type | Required | Description |
|---|---|---|---|
| `access` | `ProfileAccess` | yes | `collaborator` or `viewer`. One of: `owner`, `collaborator`, `viewer`, `unknown`. |
| `profileId` | `string (uuid)` | yes |  |

### `UserProvisioning`

What an invite sign-up set up for the new user.

| Field | Type | Required | Description |
|---|---|---|---|
| `deviceAccess` | `string or null` | no | `not_available` when the invite carried device access. |
| `identity` | `string` | yes | `provisioned`, `failed` or `not_available`. |
| `passkeySetupUrl` | `string or null` | no |  |

### `UserRecoveryCodes`

A fresh set of recovery codes, returned once. Each signs a second factor in once; the new set replaces every earlier code.

| Field | Type | Required | Description |
|---|---|---|---|
| `codes` | `string[]` | yes |  |

### `UserSecondFactor`

Your TOTP second factor (RFC 6238: SHA-1, 6 digits, 30 seconds). The secret is returned once, by `enroll`.

| Field | Type | Required | Description |
|---|---|---|---|
| `enrolled` | `boolean` | yes |  |
| `otpauthUri` | `string or null` | no | `otpauth://` URI for an authenticator app. |
| `recoveryCodes` | `string[]` | no | Recovery codes, returned once, when this is your first factor. |

### `UserToken`

An API token of the user. Its secret is never listed.

| Field | Type | Required | Description |
|---|---|---|---|
| `canMutate` | `boolean` | yes | A `read` token may still run data writes. |
| `createdAt` | `Timestamp` | yes | UTC instant as an RFC 3339 string. |
| `expiresAt` | `Timestamp or null` | no |  |
| `id` | `string` | yes |  |
| `lastUsedAt` | `Timestamp or null` | no |  |
| `name` | `string` | yes |  |
| `role` | `RoleName` | yes | One of: `any`, `read`, `read-only`, `member`, `user`, `admin`, `super-admin`. |

### `UserTokenSecret`

A minted token and its secret, returned once.

| Field | Type | Required | Description |
|---|---|---|---|
| `id` | `string` | yes |  |
| `name` | `string` | yes |  |
| `token` | `string` | yes |  |

## Example

```sh
curl -H "Authorization: Bearer $ORCA_TOKEN" "$ORCA_URL/v1/users"
```
