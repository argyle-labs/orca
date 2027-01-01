# settings

Get the settings.

## Operations

### `settings_get`

Get the settings.

| Method | Path | Operation | Needs |
|---|---|---|---|
| `GET` | `/v1/settings` | `settings_get` | — |

#### Response 200 (`Settings`)

| Field | Type | Required | Description |
|---|---|---|---|
| `channel` | `string` | no | The release channel. One of: `stable`, `beta`. |
| `timezone` | `string or null` | no | IANA timezone. |

#### Errors

| Status | Description | Type |
|---|---|---|
| `default` | The request failed. | `ApiError` |

### `settings_patch`

Patch the settings.

| Method | Path | Operation | Needs |
|---|---|---|---|
| `PATCH` | `/v1/settings` | `settings_patch` | — |

#### Request (`Settings`)

| Field | Type | Required | Description |
|---|---|---|---|
| `channel` | `string` | no | The release channel. One of: `stable`, `beta`. |
| `timezone` | `string or null` | no | IANA timezone. |

#### Response 200 (`Settings`)

| Field | Type | Required | Description |
|---|---|---|---|
| `channel` | `string` | no | The release channel. One of: `stable`, `beta`. |
| `timezone` | `string or null` | no | IANA timezone. |

#### Errors

| Status | Description | Type |
|---|---|---|
| `default` | The request failed. | `ApiError` |

## Example

```sh
curl -H "Authorization: Bearer $ORCA_TOKEN" "$ORCA_URL/v1/settings"
```
