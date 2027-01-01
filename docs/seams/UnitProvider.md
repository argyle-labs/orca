# UnitProvider

Serves the canonical verbs for the unit kinds it declares.

| Trait | Domain | Version | Feeds |
|---|---|---|---|
| `UnitProvider` | `unit` | 1 | — |

## Ops

### `invoke`

#### Args

| Field | Type | Required | Description |
|---|---|---|---|
| `args` | `VerbArgs` | yes | Typed args for one canonical verb. The variant IS the verb ([`Verb::of`]). |

#### Output (`VerbOutcome`)

| Field | Type | Required | Description |
|---|---|---|---|
| `outcome` | `"items"` | no |  |
| `value` | `ItemsOutcome` | no | A collection returned by [`Verb::List`]. |

Errors: `anyhow::Error`

### `units`

#### Args

None.

#### Output (`UnitDescriptor[]`)

Errors: `anyhow::Error`
