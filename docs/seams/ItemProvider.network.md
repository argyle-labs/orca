# ItemProvider.network

Lists the items of one kind a provider holds and applies writes to them where the provider decides.

| Trait | Domain | Version | Feeds |
|---|---|---|---|
| `ItemProvider` | `network` | 1 | `networks` |

## Ops

### `list`

#### Args

None.

#### Output (`NetworkSegment[]`)

Errors: `anyhow::Error`

### `remove`

#### Args

| Field | Type | Required | Description |
|---|---|---|---|
| `name` | `string` | yes |  |

#### Output

None.

Errors: `anyhow::Error`

### `upsert`

#### Args

| Field | Type | Required | Description |
|---|---|---|---|
| `name` | `string` | no | The network's name; rules address it by this name. |
| `subnet` | `string or null` | no | The subnet in CIDR form, e.g. `10.0.20.0/24`. |
| `vlan` | `integer or null` | no | The 802.1Q VLAN tag, 1 to 4094. |
| `wifi` | `WifiBroadcast or null` | no |  |

#### Output

None.

Errors: `anyhow::Error`
