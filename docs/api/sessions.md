# sessions

The result of a write: the change was applied and here is the new value, or it was a dry run and here is the plan.

## Operations

### `sessions_create`

Create sessions; `dryRun` returns the plan.

| Method | Path | Operation | Needs |
|---|---|---|---|
| `POST` | `/v1/sessions` | `sessions_create` | — |

#### Parameters

| Name | In | Type | Required | Description |
|---|---|---|---|---|
| `dryRun` | query | `boolean` | no |  |

#### Request (`SessionDraft`)

| Field | Type | Required | Description |
|---|---|---|---|
| `approvalClient` | `LoginClient or null` | no | The client starting a `host` sign-in by approval, shown on the approval page. One of: `cli`, `mcp`, `rest`. |
| `ceremony` | `string or null` | no | The ceremony `begin` returned. |
| `client` | `string or null` | no | The client a `client` session or `native` sign-in is for. |
| `code` | `string or null` | no | The one-time code of a native sign-in. |
| `codeChallenge` | `string or null` | no | base64url SHA-256 of the PKCE verifier. |
| `codeChallengeMethod` | `string or null` | no | `S256`, the only method. |
| `codeVerifier` | `string or null` | no | The PKCE verifier of that code. |
| `credential` | `PasskeyCredential or null` | no | The browser's reply to `navigator.credentials.get`. |
| `insecureOk` | `boolean` | no | Sign in over plain http after the user accepts the warning. |
| `kind` | `SessionKind` | yes | How a session is signed in: `web` sets the browser cookie, `client` returns a Bearer token for a named client, `native` returns the one-time-code redirect of a native sign-in, `code` redeems that code with the PKCE verifier, `host` writes this host's CLI session, and `passkey` signs in with a passkey and sets the browser cookie. One of: `web`, `client`, `native`, `code`, `host`, `passkey`. |
| `password` | `string or null` | no | Write-only: it is never returned. |
| `phase` | `PasskeyPhase or null` | no | A `passkey` sign-in's phase. One of: `begin`, `finish`. |
| `pollSecret` | `string or null` | no | The `pollSecret` an approval start returned; waiting on its `code` needs it. |
| `redirectUri` | `string or null` | no | A native redirect on the allowlist (`auth.native_redirect_uris`). |
| `state` | `string or null` | no | 1-256 URL-unreserved characters, echoed on the redirect. |
| `username` | `string or null` | no |  |

#### Response 200 (`Mutation_for_OrcaSession`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `OrcaSession` | no | A signed-in session: who it is, how it was signed in and when it expires. It is addressed as `current`. |

#### Errors

| Status | Description | Type |
|---|---|---|
| `4XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |
| `5XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |

### `sessions_bulk_patch`

Plan a PATCH of every sessions a filter matches, then apply the plan by `planId`.

| Method | Path | Operation | Needs |
|---|---|---|---|
| `PATCH` | `/v1/sessions` | `sessions_bulk_patch` | — |

#### Parameters

| Name | In | Type | Required | Description |
|---|---|---|---|---|
| `dryRun` | query | `boolean` | no |  |

#### Request (`BulkPatchArgs_for_NoFilter_and_SessionChanges_changes`)

| Field | Type | Required | Description |
|---|---|---|---|
| `changes` | `SessionChanges or null` | no | The fields to set on every matched row; needed to plan. |
| `filter` | `BulkFilter_for_NoFilter` | no | Which rows a bulk PATCH matches: the resource's typed filter, or every row with `all`. |
| `maxConcurrent` | `integer or null` | no | The most rows patched at once; 8 when omitted, and never more than 8. |
| `planId` | `string or null` | no | Apply this plan; the filter and changes are taken from it. |

#### Response 200 (`Mutation_for_BulkResult_for_OrcaSession`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `BulkResult_for_OrcaSession` | no | The result of applying a bulk PATCH plan: every frozen row, in the order it ran. |

#### Errors

| Status | Description | Type |
|---|---|---|
| `4XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |
| `5XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |

### `sessions_get`

Read sessions.

| Method | Path | Operation | Needs |
|---|---|---|---|
| `GET` | `/v1/sessions/{id}` | `sessions_get` | — |

#### Parameters

| Name | In | Type | Required | Description |
|---|---|---|---|---|
| `id` | path | `string` | yes |  |

#### Response 200 (`OrcaSession`)

| Field | Type | Required | Description |
|---|---|---|---|
| `approval` | `LoginApprovalPrompt or null` | no | A `host` sign-in's start: where to approve it and the code to match; the user fields are empty. |
| `capabilities` | `ResourceCapability[]` | no | The operations this caller's role may call, per resource, as the endpoints enforce them. |
| `challenge` | `PasskeyChallenge or null` | no | A `passkey` sign-in's `begin`: the ceremony to finish; the user fields are empty. |
| `client` | `string or null` | no | The client a `client` or `code` session is bound to. |
| `clientVerified` | `boolean` | no | The client was named by a native sign-in, not by the caller. |
| `expiresAt` | `Timestamp or null` | no |  |
| `fresh` | `SessionFreshness` | no | Which fresh factors this session holds now; an operation marked `stepUp` or `secondFactor` needs the matching one. |
| `groups` | `string[]` | no | The profiles the caller belongs to, by name. |
| `insecure` | `boolean` | no | Signed in over plain http: a short session. |
| `kind` | `SessionKind` | yes | How a session is signed in: `web` sets the browser cookie, `client` returns a Bearer token for a named client, `native` returns the one-time-code redirect of a native sign-in, `code` redeems that code with the PKCE verifier, `host` writes this host's CLI session, and `passkey` signs in with a passkey and sets the browser cookie. One of: `web`, `client`, `native`, `code`, `host`, `passkey`. |
| `profile` | `string or null` | no | The active profile. |
| `redirect` | `string or null` | no | A `native` sign-in: `redirect_uri` with the one-time `code` and the `state`. |
| `role` | `RoleName` | yes | One of: `any`, `read`, `read-only`, `member`, `user`, `admin`, `super-admin`. |
| `roles` | `RoleName[]` | no | Every role the caller's role satisfies. One of: `any`, `read`, `read-only`, `member`, `user`, `admin`, `super-admin`. |
| `secondFactorEnrollment` | `SecondFactorEnrollment` | no | Whether this user still has to enrol a second factor. One of: `settled`, `required`. |
| `theme` | `Theme` | no | The caller's colour scheme: `system` follows the device. One of: `system`, `light`, `dark`. |
| `token` | `string or null` | no | The Bearer token of a `client` or `code` session; returned only by the create that makes it. |
| `userId` | `string` | yes |  |
| `username` | `string` | yes |  |

#### Errors

| Status | Description | Type |
|---|---|---|
| `4XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |
| `5XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |

### `sessions_patch`

Set fields of sessions; `dryRun` returns the plan.

| Method | Path | Operation | Needs |
|---|---|---|---|
| `PATCH` | `/v1/sessions/{id}` | `sessions_patch` | — |

#### Parameters

| Name | In | Type | Required | Description |
|---|---|---|---|---|
| `id` | path | `string` | yes |  |
| `dryRun` | query | `boolean` | no |  |

#### Request (`PatchArgs_for_SessionKey_and_SessionChanges_changes`)

| Field | Type | Required | Description |
|---|---|---|---|
| `profile` | `string or null` | no | The profile to make active, by id. |
| `theme` | `Theme or null` | no | One of: `system`, `light`, `dark`. |

#### Response 200 (`Mutation_for_OrcaSession`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `OrcaSession` | no | A signed-in session: who it is, how it was signed in and when it expires. It is addressed as `current`. |

#### Errors

| Status | Description | Type |
|---|---|---|
| `4XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |
| `5XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |

### `sessions_delete`

Delete sessions; `dryRun` returns the plan.

| Method | Path | Operation | Needs |
|---|---|---|---|
| `DELETE` | `/v1/sessions/{id}` | `sessions_delete` | — |

#### Parameters

| Name | In | Type | Required | Description |
|---|---|---|---|---|
| `id` | path | `string` | yes |  |
| `dryRun` | query | `boolean` | no |  |

#### Response 200 (`Mutation_for_OrcaSession`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `OrcaSession` | no | A signed-in session: who it is, how it was signed in and when it expires. It is addressed as `current`. |

#### Errors

| Status | Description | Type |
|---|---|---|
| `4XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |
| `5XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |

### `sessions_password_create`

Record one of the password of sessions by `id`.

| Method | Path | Operation | Needs |
|---|---|---|---|
| `POST` | `/v1/sessions/{id}/password` | `sessions_password_create` | — |

#### Parameters

| Name | In | Type | Required | Description |
|---|---|---|---|---|
| `id` | path | `string` | yes |  |
| `dryRun` | query | `boolean` | no |  |

#### Request (`PostArgs_for_SessionKey_and_PasswordChange`)

| Field | Type | Required | Description |
|---|---|---|---|
| `currentPassword` | `string` | yes | Write-only: it is never returned. |
| `id` | `string` | yes | Always `current`. |
| `newPassword` | `string` | yes | At least 8 characters. Write-only: it is never returned. |

#### Response 200 (`Mutation_for_SessionPassword`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `SessionPassword` | no | The password was changed. |

#### Errors

| Status | Description | Type |
|---|---|---|
| `4XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |
| `5XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |

### `sessions_second_factor_create`

Record one of the second_factor of sessions by `id`.

| Method | Path | Operation | Needs |
|---|---|---|---|
| `POST` | `/v1/sessions/{id}/second_factor` | `sessions_second_factor_create` | — |

#### Parameters

| Name | In | Type | Required | Description |
|---|---|---|---|---|
| `id` | path | `string` | yes |  |
| `dryRun` | query | `boolean` | no |  |

#### Request (`PostArgs_for_SessionKey_and_SecondFactorProof`)

| Field | Type | Required | Description |
|---|---|---|---|
| `ceremony` | `string or null` | no |  |
| `code` | `string or null` | no | A TOTP or recovery code. Write-only: it is never returned. |
| `credential` | `PasskeyCredential or null` | no |  |
| `id` | `string` | yes | Always `current`. |
| `method` | `SecondFactorMethod` | yes | How a second factor is proven. `totp` takes an authenticator code; `recovery_code` spends one recovery code; `passkey` runs a passkey ceremony, which also counts as a step-up. One of: `totp`, `recovery_code`, `passkey`. |
| `phase` | `PasskeyPhase or null` | no | One of: `begin`, `finish`. |

#### Response 200 (`Mutation_for_SessionSecondFactor`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `SessionSecondFactor` | no | A fresh second factor on the session and when it lapses, or a passkey `begin`'s challenge. |

#### Errors

| Status | Description | Type |
|---|---|---|
| `4XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |
| `5XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |

### `sessions_step_up_create`

Record one of the step_up of sessions by `id`.

| Method | Path | Operation | Needs |
|---|---|---|---|
| `POST` | `/v1/sessions/{id}/step_up` | `sessions_step_up_create` | — |

#### Parameters

| Name | In | Type | Required | Description |
|---|---|---|---|---|
| `id` | path | `string` | yes |  |
| `dryRun` | query | `boolean` | no |  |

#### Request (`PostArgs_for_SessionKey_and_SessionProof`)

| Field | Type | Required | Description |
|---|---|---|---|
| `id` | `string` | yes | Always `current`. |
| `password` | `string` | yes | Write-only: it is never returned. |

#### Response 200 (`Mutation_for_SessionStepUp`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `SessionStepUp` | no | A fresh factor on the session and when it lapses. |

#### Errors

| Status | Description | Type |
|---|---|---|
| `4XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |
| `5XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |

## Types

### `BulkFilter_for_NoFilter`

Which rows a bulk PATCH matches: the resource's typed filter, or every row with `all`.

| Field | Type | Required | Description |
|---|---|---|---|
| `all` | `boolean` | no | Match every row; required when no filter field is set. |

### `BulkResult_for_OrcaSession`

The result of applying a bulk PATCH plan: every frozen row, in the order it ran.

| Field | Type | Required | Description |
|---|---|---|---|
| `items` | `BulkItem_for_OrcaSession[]` | yes |  |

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

### `LoginApprovalPrompt`

A sign-in waiting for approval: open `url` in a signed-in browser and approve it if it shows `code`.

| Field | Type | Required | Description |
|---|---|---|---|
| `client` | `LoginClient` | yes | The client asking for a sign-in by approval. One of: `cli`, `mcp`, `rest`. |
| `code` | `string` | yes | Pass it back as `code` to wait for the answer. |
| `expiresAt` | `Timestamp` | yes | UTC instant as an RFC 3339 string. |
| `pollSecret` | `string` | yes | Pass it back as `pollSecret` with `code`; only its holder receives the session. |
| `url` | `string` | yes |  |

### `PasskeyChallenge`

An open passkey ceremony: finish it with `ceremony` within 5 minutes, once.

| Field | Type | Required | Description |
|---|---|---|---|
| `ceremony` | `string` | yes |  |
| `options` | `PasskeyOptions` | yes | The `publicKey` options for `navigator.credentials.create` (with `rp` and `user`) or `get` (with `rpId`). |

### `PasskeyCredential`

The browser's reply to `navigator.credentials.create` or `get`, as `PublicKeyCredential.toJSON()`.

| Field | Type | Required | Description |
|---|---|---|---|
| `rawId` | `string` | yes |  |
| `response` | `PasskeyResponse` | yes | The browser's `AuthenticatorResponse`, base64url fields as in `PublicKeyCredential.toJSON()`. |

### `ResourceCapability`

The operations of one resource the caller's role may call.

| Field | Type | Required | Description |
|---|---|---|---|
| `operations` | `OperationCapability[]` | yes |  |
| `resource` | `string` | yes |  |

### `SessionChanges`

The session fields to set.

| Field | Type | Required | Description |
|---|---|---|---|
| `profile` | `string or null` | no | The profile to make active, by id. |
| `theme` | `Theme or null` | no | One of: `system`, `light`, `dark`. |

### `SessionFreshness`

Which fresh factors this session holds now; an operation marked `stepUp` or `secondFactor` needs the matching one.

| Field | Type | Required | Description |
|---|---|---|---|
| `secondFactor` | `boolean` | no |  |
| `stepUp` | `boolean` | no |  |

### `SessionPassword`

The password was changed.

| Field | Type | Required | Description |
|---|---|---|---|
| `changed` | `boolean` | yes |  |

### `SessionSecondFactor`

A fresh second factor on the session and when it lapses, or a passkey `begin`'s challenge.

| Field | Type | Required | Description |
|---|---|---|---|
| `challenge` | `PasskeyChallenge or null` | no |  |
| `freshUntil` | `string or null` | no |  |

### `SessionStepUp`

A fresh factor on the session and when it lapses.

| Field | Type | Required | Description |
|---|---|---|---|
| `freshUntil` | `string` | yes |  |

## Example

```sh
curl -H "Authorization: Bearer $ORCA_TOKEN" "$ORCA_URL/v1/sessions/{id}"
```
