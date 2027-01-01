# TunnelProvider

Brings a tunnel to a peer up and down.

| Trait | Domain | Version | Feeds |
|---|---|---|---|
| `TunnelProvider` | `tunnel` | 1 | — |

## Ops

### `apply`

#### Args

| Field | Type | Required | Description |
|---|---|---|---|
| `dns` | `string[]` | no |  |
| `local_address` | `string` | yes | Local tunnel address in CIDR form. |
| `peer` | `PeerSpec` | yes | The remote peer a tunnel is pointed at. |
| `provider` | `string` | yes | Provider registry name that owns the tunnel. |
| `tunnel_id` | `string` | yes |  |

#### Output (`TunnelApplyOutcome`)

| Field | Type | Required | Description |
|---|---|---|---|
| `applied` | `string[]` | no | Human-readable list of the settings that were changed. |
| `changed` | `boolean` | yes |  |

Errors: `anyhow::Error`

### `list`

#### Args

| Field | Type | Required | Description |
|---|---|---|---|
| `id` | `string or null` | no | Restrict to a single tunnel id. |

#### Output (`TunnelState[]`)

Errors: `anyhow::Error`

### `port_alias_set`

#### Args

| Field | Type | Required | Description |
|---|---|---|---|
| `alias` | `string` | yes |  |
| `ports` | `integer (uint16)[]` | no |  |

#### Output (`PortAliasOutcome`)

| Field | Type | Required | Description |
|---|---|---|---|
| `changed` | `boolean` | yes |  |

Errors: `anyhow::Error`
