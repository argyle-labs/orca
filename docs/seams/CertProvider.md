# CertProvider

Lists, issues, and renews TLS certificates.

| Trait | Domain | Version | Feeds |
|---|---|---|---|
| `CertProvider` | `cert` | 1 | — |

## Ops

### `certs`

#### Args

None.

#### Output (`Certificate[]`)

Errors: `anyhow::Error`

### `issue`

#### Args

| Field | Type | Required | Description |
|---|---|---|---|
| `names` | `string[]` | yes |  |

#### Output (`Certificate`)

| Field | Type | Required | Description |
|---|---|---|---|
| `issuer` | `string` | yes |  |
| `names` | `string[]` | yes |  |
| `not_after` | `string` | yes | RFC 3339 UTC. |

Errors: `anyhow::Error`

### `renew`

#### Args

| Field | Type | Required | Description |
|---|---|---|---|
| `names` | `string[]` | yes |  |

#### Output (`Certificate`)

| Field | Type | Required | Description |
|---|---|---|---|
| `issuer` | `string` | yes |  |
| `names` | `string[]` | yes |  |
| `not_after` | `string` | yes | RFC 3339 UTC. |

Errors: `anyhow::Error`
