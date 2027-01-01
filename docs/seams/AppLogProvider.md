# AppLogProvider

Reads an app's own log lines at a level.

| Trait | Domain | Version | Feeds |
|---|---|---|---|
| `AppLogProvider` | `app_logs` | 1 | — |

## Ops

### `set_level`

#### Args

| Field | Type | Required | Description |
|---|---|---|---|
| `app` | `string` | yes |  |
| `level` | `string` | yes |  |

#### Output (`AppLogLevelOutcome`)

| Field | Type | Required | Description |
|---|---|---|---|
| `app` | `string` | yes |  |
| `level` | `string` | yes |  |
| `message` | `string` | yes |  |
| `ok` | `boolean` | yes |  |

Errors: `anyhow::Error`

### `sources`

#### Args

None.

#### Output (`AppLogSource[]`)

Errors: `anyhow::Error`
