# ItemProvider.automation

| Trait | Domain | Version | Feeds |
|---|---|---|---|
| `ItemProvider` | `automation` | 1 | — |

## Ops

### `list`

#### Args

None.

#### Output (`Automation[]`)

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
| `definition` | `string` | no | The triggers, conditions and actions in the provider's own format. |
| `description` | `string or null` | no |  |
| `enabled` | `boolean` | no | An automation that is off never runs. |
| `mode` | `AutomationMode` | no | What an automation does when it triggers while a run is still going. One of: `single`, `restart`, `queued`, `parallel`, `unknown`. |
| `name` | `string` | no | The automation's unique name. |

#### Output

None.

Errors: `anyhow::Error`
