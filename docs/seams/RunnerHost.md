# RunnerHost

Reports what a forge says a CI runner is doing.

| Trait | Domain | Version | Feeds |
|---|---|---|---|
| `RunnerHost` | `runner_host` | 1 | — |

## Ops

### `runner_status`

#### Args

| Field | Type | Required | Description |
|---|---|---|---|
| `address` | `string` | yes | Forge address the runner registered against. The forge plugin refuses when the endpoint does not serve it. |
| `endpoint` | `string` | yes | Forge endpoint the runner is registered with, as the forge plugin names it. |
| `runnerId` | `integer (int64)` | yes | Id the forge assigned the runner at registration. |

#### Output (`RunnerStatus`)

| Field | Type | Required | Description |
|---|---|---|---|
| `activity` | `RunnerActivity` | yes | What the forge says a runner is doing right now. One of: `idle`, `active`, `offline`. |
| `runnerId` | `integer (int64)` | yes |  |

Errors: `anyhow::Error`
