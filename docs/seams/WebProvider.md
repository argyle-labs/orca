# WebProvider

Answers HTTP requests for the paths it serves.

| Trait | Domain | Version | Feeds |
|---|---|---|---|
| `WebProvider` | `web` | 1 | — |

## Ops

### `render`

#### Args

| Field | Type | Required | Description |
|---|---|---|---|
| `body_b64` | `string` | no | Base64-encoded request body. Empty string = no body. |
| `headers` | `array[]` | no | Request headers, lowercased names → values, in receive order. |
| `method` | `string` | no | HTTP method, uppercased (`"GET"`, `"POST"`, …). |
| `path` | `string` | yes | Request path (already stripped of query string), leading slash included. |

#### Output (`WebResponse`)

| Field | Type | Required | Description |
|---|---|---|---|
| `body_b64` | `string` | no | Base64-encoded response body. Empty string = empty body. |
| `headers` | `array[]` | no | Response headers, name → value, in emit order. |
| `status` | `integer (uint16)` | yes | HTTP status code. |

Errors: `anyhow::Error`
