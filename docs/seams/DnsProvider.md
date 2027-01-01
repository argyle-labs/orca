# DnsProvider

Manages DNS records, rewrites, and upstream resolvers.

| Trait | Domain | Version | Feeds |
|---|---|---|---|
| `DnsProvider` | `dns` | 1 | — |

## Ops

### `record_delete`

#### Args

| Field | Type | Required | Description |
|---|---|---|---|
| `name` | `string` | yes |  |
| `record_type` | `DnsRecordType` | yes | DNS resource record type. One of: `a`, `aaaa`, `cname`, `txt`, `mx`, `srv`, `unknown`. |
| `ttl` | `integer or null` | no |  |
| `value` | `string` | yes |  |

#### Output

None.

Errors: `anyhow::Error`

### `record_put`

#### Args

| Field | Type | Required | Description |
|---|---|---|---|
| `name` | `string` | yes |  |
| `record_type` | `DnsRecordType` | yes | DNS resource record type. One of: `a`, `aaaa`, `cname`, `txt`, `mx`, `srv`, `unknown`. |
| `ttl` | `integer or null` | no |  |
| `value` | `string` | yes |  |

#### Output

None.

Errors: `anyhow::Error`

### `records`

#### Args

None.

#### Output (`DnsRecord[]`)

Errors: `anyhow::Error`

### `rewrite_delete`

#### Args

| Field | Type | Required | Description |
|---|---|---|---|
| `answer` | `string` | yes |  |
| `domain` | `string` | yes |  |

#### Output

None.

Errors: `anyhow::Error`

### `rewrite_put`

#### Args

| Field | Type | Required | Description |
|---|---|---|---|
| `answer` | `string` | yes |  |
| `domain` | `string` | yes |  |

#### Output

None.

Errors: `anyhow::Error`

### `rewrites`

#### Args

None.

#### Output (`DnsRewrite[]`)

Errors: `anyhow::Error`

### `upstreams`

#### Args

None.

#### Output (`DnsUpstreams`)

| Field | Type | Required | Description |
|---|---|---|---|
| `bootstrap` | `string[]` | no | Plain resolvers used to look up encrypted upstream hostnames. |
| `servers` | `string[]` | yes |  |

Errors: `anyhow::Error`

### `upstreams_set`

#### Args

| Field | Type | Required | Description |
|---|---|---|---|
| `bootstrap` | `string[]` | no | Plain resolvers used to look up encrypted upstream hostnames. |
| `servers` | `string[]` | yes |  |

#### Output

None.

Errors: `anyhow::Error`
