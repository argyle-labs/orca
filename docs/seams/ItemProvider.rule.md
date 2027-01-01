# ItemProvider.rule

Lists the items of one kind a provider holds and applies writes to them where the provider decides.

| Trait | Domain | Version | Feeds |
|---|---|---|---|
| `ItemProvider` | `rule` | 1 | `rules` |

## Ops

### `list`

#### Args

None.

#### Output (`TrafficRule[]`)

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
| `fromAddresses` | `string[]` | no |  |
| `rule` | `TrafficRule` | yes | A firewall or NAT rule between two named peers. |
| `toAddresses` | `string[]` | no |  |

#### Output

None.

Errors: `anyhow::Error`
