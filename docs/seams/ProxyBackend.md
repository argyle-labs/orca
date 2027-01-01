# ProxyBackend

Reads, validates, and writes a reverse proxy's whole config; core makes every write safe.

| Trait | Domain | Version | Feeds |
|---|---|---|---|
| `ProxyBackend` | `proxy` | 1 | — |

## Ops

### `config`

#### Args

None.

#### Output (`ProxyConfig`)

| Field | Type | Required | Description |
|---|---|---|---|
| `routes` | `ProxyRoute[]` | yes |  |

Errors: `anyhow::Error`

### `config_put`

#### Args

| Field | Type | Required | Description |
|---|---|---|---|
| `routes` | `ProxyRoute[]` | yes |  |

#### Output

None.

Errors: `anyhow::Error`

### `validate`

#### Args

| Field | Type | Required | Description |
|---|---|---|---|
| `routes` | `ProxyRoute[]` | yes |  |

#### Output

None.

Errors: `anyhow::Error`
