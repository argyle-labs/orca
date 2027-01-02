# sessions

## `sessions_bulk_patch`

Plan a PATCH of every sessions a filter matches, then apply the plan by `planId`.

REST: `PATCH /v1/sessions` (`sessions_bulk_patch`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `changes` | `SessionChanges or null` | no | The fields to set on every matched row; needed to plan. |
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `filter` | `BulkFilter_for_NoFilter` | no | Which rows a bulk PATCH matches: the resource's typed filter, or every row with `all`. |
| `maxConcurrent` | `integer or null` | no | The most rows patched at once; 8 when omitted, and never more than 8. |
| `planId` | `string or null` | no | Apply this plan; the filter and changes are taken from it. |

### Output (`Mutation_for_BulkResult_for_OrcaSession`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `BulkResult_for_OrcaSession` | no | The result of applying a bulk PATCH plan: every frozen row, in the order it ran. |

## `sessions_create`

Create sessions; `dryRun` returns the plan.

REST: `POST /v1/sessions` (`sessions_create`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `approvalClient` | `LoginClient or null` | no | The client starting a `host` sign-in by approval, shown on the approval page. One of: `cli`, `mcp`, `rest`. |
| `ceremony` | `string or null` | no | The ceremony `begin` returned. |
| `client` | `string or null` | no | The client a `client` session or `native` sign-in is for. |
| `code` | `string or null or object` | no | The one-time code of a native sign-in. |
| `codeChallenge` | `string or null` | no | base64url SHA-256 of the PKCE verifier. |
| `codeChallengeMethod` | `string or null` | no | `S256`, the only method. |
| `codeVerifier` | `string or null or object` | no | The PKCE verifier of that code. |
| `credential` | `PasskeyCredential or null` | no | The browser's reply to `navigator.credentials.get`. |
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `insecureOk` | `boolean` | no | Sign in over plain http after the user accepts the warning. |
| `kind` | `SessionKind` | yes | How a session is signed in: `web` sets the browser cookie, `client` returns a Bearer token for a named client, `native` returns the one-time-code redirect of a native sign-in, `code` redeems that code with the PKCE verifier, `host` writes this host's CLI session, and `passkey` signs in with a passkey and sets the browser cookie. One of: `web`, `client`, `native`, `code`, `host`, `passkey`. |
| `password` | `string or null or object` | no | Write-only: it is never returned. |
| `phase` | `PasskeyPhase or null` | no | A `passkey` sign-in's phase. One of: `begin`, `finish`. |
| `pollSecret` | `string or null or object` | no | The `pollSecret` an approval start returned; waiting on its `code` needs it. |
| `redirectUri` | `string or null` | no | A native redirect on the allowlist (`auth.native_redirect_uris`). |
| `state` | `string or null` | no | 1-256 URL-unreserved characters, echoed on the redirect. |
| `username` | `string or null` | no |  |

### Output (`Mutation_for_OrcaSession`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `OrcaSession` | no | A signed-in session: who it is, how it was signed in and when it expires. It is addressed as `current`. |

## `sessions_delete`

Delete sessions; `dryRun` returns the plan.

REST: `DELETE /v1/sessions/{id}` (`sessions_delete`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `id` | `string` | yes | Always `current`. |

### Output (`Mutation_for_OrcaSession`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `OrcaSession` | no | A signed-in session: who it is, how it was signed in and when it expires. It is addressed as `current`. |

## `sessions_get`

Read sessions.

REST: `GET /v1/sessions/{id}` (`sessions_get`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `id` | `string` | yes | Always `current`. |

### Output (`OrcaSession`)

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

## `sessions_password_create`

Record one of the password of sessions by `id`.

REST: `POST /v1/sessions/{id}/password` (`sessions_password_create`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `currentPassword` | `string or object` | yes | Write-only: it is never returned. |
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `id` | `string` | yes | Always `current`. |
| `newPassword` | `string or object` | yes | At least 8 characters. Write-only: it is never returned. |

### Output (`Mutation_for_SessionPassword`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `SessionPassword` | no | The password was changed. |

## `sessions_patch`

Set fields of sessions; `dryRun` returns the plan.

REST: `PATCH /v1/sessions/{id}` (`sessions_patch`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `id` | `string` | yes | Always `current`. |
| `profile` | `string or null` | no | The profile to make active, by id. |
| `theme` | `Theme or null` | no | One of: `system`, `light`, `dark`. |

### Output (`Mutation_for_OrcaSession`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `OrcaSession` | no | A signed-in session: who it is, how it was signed in and when it expires. It is addressed as `current`. |

## `sessions_second_factor_create`

Record one of the second_factor of sessions by `id`.

REST: `POST /v1/sessions/{id}/second_factor` (`sessions_second_factor_create`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `ceremony` | `string or null` | no |  |
| `code` | `string or null or object` | no | A TOTP or recovery code. Write-only: it is never returned. |
| `credential` | `PasskeyCredential or null` | no |  |
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `id` | `string` | yes | Always `current`. |
| `method` | `SecondFactorMethod` | yes | How a second factor is proven. `totp` takes an authenticator code; `recovery_code` spends one recovery code; `passkey` runs a passkey ceremony, which also counts as a step-up. One of: `totp`, `recovery_code`, `passkey`. |
| `phase` | `PasskeyPhase or null` | no | One of: `begin`, `finish`. |

### Output (`Mutation_for_SessionSecondFactor`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `SessionSecondFactor` | no | A fresh second factor on the session and when it lapses, or a passkey `begin`'s challenge. |

## `sessions_step_up_create`

Record one of the step_up of sessions by `id`.

REST: `POST /v1/sessions/{id}/step_up` (`sessions_step_up_create`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `id` | `string` | yes | Always `current`. |
| `password` | `string or object` | yes | Write-only: it is never returned. |

### Output (`Mutation_for_SessionStepUp`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `SessionStepUp` | no | A fresh factor on the session and when it lapses. |
