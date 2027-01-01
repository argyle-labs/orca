# VpnProvider

Opens VPN sessions and port forwards.

| Trait | Domain | Version | Feeds |
|---|---|---|---|
| `VpnProvider` | `vpn` | 1 | — |

## Ops

### `port_forward`

#### Args

| Field | Type | Required | Description |
|---|---|---|---|
| `server_cn` | `string` | yes |  |
| `server_vip` | `string` | yes |  |

#### Output (`PortForward`)

| Field | Type | Required | Description |
|---|---|---|---|
| `expires_at` | `integer or null` | no |  |
| `port` | `integer (uint16)` | yes |  |
| `refresh_secs` | `integer (uint32)` | yes |  |

Errors: `anyhow::Error`

### `session`

#### Args

| Field | Type | Required | Description |
|---|---|---|---|
| `client_pubkey` | `string` | yes |  |
| `region` | `string or null` | no | Preferred server region; `None` = provider's choice. |
| `require_port_forward` | `boolean` | no | Only pick a server that supports port forwarding. |

#### Output (`Session`)

| Field | Type | Required | Description |
|---|---|---|---|
| `dns` | `string[]` | no |  |
| `endpoint_host` | `string` | yes |  |
| `endpoint_port` | `integer (uint16)` | yes |  |
| `expires_at` | `integer or null` | no | Unix seconds the session expires; `None` = no stated expiry. |
| `local_address` | `string` | yes | Client tunnel address in CIDR form. |
| `server_cn` | `string` | yes | Server certificate common name, used for port-forward requests. |
| `server_pubkey` | `string` | yes |  |
| `server_vip` | `string` | yes | Server's in-tunnel address, used for port-forward requests. |

Errors: `anyhow::Error`
