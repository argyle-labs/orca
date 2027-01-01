# SecretsBackend

Stores, resolves and restores secret values for the schemes it serves.

| Trait | Domain | Version | Feeds |
|---|---|---|---|
| `SecretsBackend` | `secrets_backend` | 1 | `secrets` |

## Ops

### `capabilities`

#### Args

None.

#### Output (`BackendCapabilities`)

| Field | Type | Required | Description |
|---|---|---|---|
| `put` | `Capability` | yes |  |
| `resolve` | `Capability` | yes |  |
| `restore` | `Capability` | yes |  |
| `schemes` | `string[]` | no |  |

Errors: —

### `item`

#### Args

| Field | Type | Required | Description |
|---|---|---|---|
| `ref_path` | `string` | yes |  |

#### Output (`map<string, string>`)

Errors: `anyhow::Error`

### `put`

#### Args

| Field | Type | Required | Description |
|---|---|---|---|
| `ref_path` | `string` | yes |  |
| `value` | `string` | yes |  |

#### Output

None.

Errors: `anyhow::Error`

### `ref_scope`

#### Args

| Field | Type | Required | Description |
|---|---|---|---|
| `ref_path` | `string` | yes |  |

#### Output (`string[]`)

Errors: `anyhow::Error`

### `resolve`

#### Args

| Field | Type | Required | Description |
|---|---|---|---|
| `ref_path` | `string` | yes |  |

#### Output (`string`)

Errors: `anyhow::Error`

### `restore`

#### Args

| Field | Type | Required | Description |
|---|---|---|---|
| `ref_path` | `string` | yes |  |

#### Output

None.

Errors: `anyhow::Error`
