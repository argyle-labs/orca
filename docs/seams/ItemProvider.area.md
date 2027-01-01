# ItemProvider.area

Lists the items of one kind a provider holds and applies writes to them where the provider decides.

| Trait | Domain | Version | Feeds |
|---|---|---|---|
| `ItemProvider` | `area` | 1 | `areas` |

## Ops

### `list`

#### Args

None.

#### Output (`Area[]`)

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
| `kind` | `AreaKind` | no | Where an area sits in a home: the home, a floor of it, or a room on a floor. One of: `home`, `floor`, `room`, `unknown`. |
| `name` | `string` | no | The area's unique name. |
| `parent` | `string or null` | no | The name of the area this one is in; unset for a home. |

#### Output

None.

Errors: `anyhow::Error`
