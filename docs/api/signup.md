# signup

Whether a sign-up is open to this caller, and why.

## Operations

### `signup_get`

Read signup.

| Method | Path | Operation | Needs |
|---|---|---|---|
| `GET` | `/v1/signup` | `signup_get` | — |

#### Parameters

| Name | In | Type | Required | Description |
|---|---|---|---|---|
| `invite` | query | `string or null` | no |  |

#### Response 200 (`SignupStatus`)

| Field | Type | Required | Description |
|---|---|---|---|
| `allowed` | `boolean` | yes |  |
| `inviter` | `string or null` | no |  |
| `reason` | `string` | yes | `first_user`, `public_signup_enabled`, `closed`, `invite` or `invite_invalid`. |

#### Errors

| Status | Description | Type |
|---|---|---|
| `4XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |
| `5XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |

## Example

```sh
curl -H "Authorization: Bearer $ORCA_TOKEN" "$ORCA_URL/v1/signup"
```
