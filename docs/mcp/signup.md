# signup

## `signup_get`

Read signup.

REST: `GET /v1/signup` (`signup_get`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `invite` | `string or null or object` | no |  |

### Output (`SignupStatus`)

| Field | Type | Required | Description |
|---|---|---|---|
| `allowed` | `boolean` | yes |  |
| `inviter` | `string or null` | no |  |
| `reason` | `string` | yes | `bootstrap`, `public_signup_enabled`, `closed`, `invite` or `invite_invalid`. |
