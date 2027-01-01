# ItemProvider.device

Lists the items of one kind a provider holds and applies writes to them where the provider decides.

| Trait | Domain | Version | Feeds |
|---|---|---|---|
| `ItemProvider` | `device` | 1 | `devices` |

## Ops

### `list`

#### Args

None.

#### Output (`DeviceReport[]`)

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
| `area` | `string or null` | no | The provider's name for the area the device is in. |
| `identities` | `string[]` | yes | Stable identities, each `<scheme>:<value>`, e.g. `mac:aa:bb:cc:dd:ee:ff`, `serial:XYZ` or `<provider>:<its id>`. |
| `ip` | `string or null` | no |  |
| `kind` | `DeviceClass or null` | no | One of: `network`, `client`, `compute`, `storage`, `sensor`, `light`, `switch`, `media`, `peripheral`, `unknown`. |
| `mac` | `string or null` | no |  |
| `manufacturer` | `string or null` | no |  |
| `model` | `string or null` | no |  |
| `name` | `string or null` | no |  |

#### Output

None.

Errors: `anyhow::Error`
