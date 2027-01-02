# `orca sessions`

Manage sessions

## `orca sessions bulk-patch`

Plan a PATCH of every sessions a filter matches, then apply the plan by `planId`.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no | `false` | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--all` | `flag` | no | `false` | Match every row; required when no filter field is set. |
| `--changes` | `CHANGES` | no |  | The fields to set on every matched row; needed to plan. |
| `--plan-id` | `PLAN_ID` | no |  | Apply this plan; the filter and changes are taken from it. |
| `--max-concurrent` | `MAX_CONCURRENT` | no |  | The most rows patched at once; 8 when omitted, and never more than 8. |

## `orca sessions create`

Create sessions; `dryRun` returns the plan.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no | `false` | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--kind` | `web \| client \| native \| code \| host \| passkey` | yes |  |  |
| `--username` | `USERNAME` | no |  |  |
| `--password` | `PASSWORD` | no |  | Write-only: it is never returned. |
| `--client` | `CLIENT` | no |  | The client a `client` session or `native` sign-in is for. |
| `--redirect-uri` | `REDIRECT_URI` | no |  | A native redirect on the allowlist (`auth.native_redirect_uris`). |
| `--state` | `STATE` | no |  | 1-256 URL-unreserved characters, echoed on the redirect. |
| `--code-challenge` | `CODE_CHALLENGE` | no |  | base64url SHA-256 of the PKCE verifier. |
| `--code-challenge-method` | `CODE_CHALLENGE_METHOD` | no |  | `S256`, the only method. |
| `--code` | `CODE` | no |  | The one-time code of a native sign-in. |
| `--code-verifier` | `CODE_VERIFIER` | no |  | The PKCE verifier of that code. |
| `--insecure-ok` | `flag` | no | `false` | Sign in over plain http after the user accepts the warning. |
| `--phase` | `begin \| finish` | no |  | A `passkey` sign-in's phase. |
| `--ceremony` | `CEREMONY` | no |  | The ceremony `begin` returned. |
| `--credential` | `CREDENTIAL` | no |  | The browser's reply to `navigator.credentials.get`. |
| `--approval-client` | `cli \| mcp \| rest` | no |  | The client starting a `host` sign-in by approval, shown on the approval page. |
| `--poll-secret` | `POLL_SECRET` | no |  | The `pollSecret` an approval start returned; waiting on its `code` needs it. |
| `--password-stdin` | `flag` | no | `false` | Read this value from stdin, keeping it out of argv; preferred. |

## `orca sessions delete`

Delete sessions; `dryRun` returns the plan.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no | `false` | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--id` | `ID` | no | `current` | Always `current`. |

## `orca sessions get`

Read sessions.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--id` | `ID` | no | `current` | Always `current`. |

## `orca sessions password`

Manage password

### `orca sessions password create`

Record one of the password of sessions by `id`.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no | `false` | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--id` | `ID` | no | `current` | Always `current`. |
| `--current-password` | `CURRENT_PASSWORD` | yes |  | Write-only: it is never returned. |
| `--new-password` | `NEW_PASSWORD` | yes |  | At least 8 characters. Write-only: it is never returned. |

## `orca sessions patch`

Set fields of sessions; `dryRun` returns the plan.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no | `false` | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--id` | `ID` | no | `current` | Always `current`. |
| `--profile` | `PROFILE` | no |  | The profile to make active, by id. |
| `--theme` | `system \| light \| dark` | no |  |  |

## `orca sessions second_factor`

Manage second_factor

### `orca sessions second_factor create`

Record one of the second_factor of sessions by `id`.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no | `false` | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--id` | `ID` | no | `current` | Always `current`. |
| `--method` | `totp \| recovery-code \| passkey` | yes |  |  |
| `--code` | `CODE` | no |  | A TOTP or recovery code. Write-only: it is never returned. |
| `--phase` | `begin \| finish` | no |  |  |
| `--ceremony` | `CEREMONY` | no |  |  |
| `--credential` | `CREDENTIAL` | no |  |  |

## `orca sessions step_up`

Manage step_up

### `orca sessions step_up create`

Record one of the step_up of sessions by `id`.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no | `false` | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--id` | `ID` | no | `current` | Always `current`. |
| `--password` | `PASSWORD` | yes |  | Write-only: it is never returned. |
| `--password-stdin` | `flag` | no | `false` | Read this value from stdin, keeping it out of argv; preferred. |

## Example

```sh
orca sessions bulk-patch
```
