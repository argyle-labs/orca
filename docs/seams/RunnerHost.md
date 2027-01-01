# RunnerHost

Reports what a forge says a CI runner is doing, and installs, upgrades, drains, removes and health-checks runner workloads.

| Trait | Domain | Version | Feeds |
|---|---|---|---|
| `RunnerHost` | `runner_host` | 1 | — |

## Ops

### `drain`

Stops the runner taking new jobs; running jobs finish.

#### Args

| Field | Type | Required | Description |
|---|---|---|---|
| `forgeUrl` | `string` | yes | Web origin of the forge, e.g. `https://gitea.example`. |
| `workloadId` | `string` | yes | Id of the `runner` workload. |

#### Output (`RunnerState`)

| Field | Type | Required | Description |
|---|---|---|---|
| `activity` | `RunnerActivity` | yes | What the forge says a runner is doing right now. One of: `idle`, `active`, `offline`. |
| `draining` | `boolean` | yes | Accepting no new jobs. |
| `forgeUrl` | `string` | yes | Web origin of the forge, e.g. `https://gitea.example`. |
| `runnerId` | `integer or null` | no | Id the forge assigned at registration; absent once removed. |
| `version` | `string` | yes |  |
| `workloadId` | `string` | yes | Id of the `runner` workload. |

Errors: `anyhow::Error`

### `health`

#### Args

| Field | Type | Required | Description |
|---|---|---|---|
| `forgeUrl` | `string` | yes | Web origin of the forge, e.g. `https://gitea.example`. |
| `workloadId` | `string` | yes | Id of the `runner` workload. |

#### Output (`Finding[]`)

Errors: `anyhow::Error`

### `install`

#### Args

| Field | Type | Required | Description |
|---|---|---|---|
| `forgeUrl` | `string` | yes | Web origin of the forge, e.g. `https://gitea.example`. |
| `labels` | `string[]` | no |  |
| `name` | `string` | yes |  |
| `systemId` | `string` | yes | Id of the system the runner runs on. |
| `version` | `string` | yes |  |
| `workloadId` | `string` | yes | Id of the `runner` workload. |

#### Output (`RunnerState`)

| Field | Type | Required | Description |
|---|---|---|---|
| `activity` | `RunnerActivity` | yes | What the forge says a runner is doing right now. One of: `idle`, `active`, `offline`. |
| `draining` | `boolean` | yes | Accepting no new jobs. |
| `forgeUrl` | `string` | yes | Web origin of the forge, e.g. `https://gitea.example`. |
| `runnerId` | `integer or null` | no | Id the forge assigned at registration; absent once removed. |
| `version` | `string` | yes |  |
| `workloadId` | `string` | yes | Id of the `runner` workload. |

Errors: `anyhow::Error`

### `remove`

Deregisters the runner from the forge and removes its workload.

#### Args

| Field | Type | Required | Description |
|---|---|---|---|
| `forgeUrl` | `string` | yes | Web origin of the forge, e.g. `https://gitea.example`. |
| `workloadId` | `string` | yes | Id of the `runner` workload. |

#### Output (`RunnerState`)

| Field | Type | Required | Description |
|---|---|---|---|
| `activity` | `RunnerActivity` | yes | What the forge says a runner is doing right now. One of: `idle`, `active`, `offline`. |
| `draining` | `boolean` | yes | Accepting no new jobs. |
| `forgeUrl` | `string` | yes | Web origin of the forge, e.g. `https://gitea.example`. |
| `runnerId` | `integer or null` | no | Id the forge assigned at registration; absent once removed. |
| `version` | `string` | yes |  |
| `workloadId` | `string` | yes | Id of the `runner` workload. |

Errors: `anyhow::Error`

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

### `upgrade`

#### Args

| Field | Type | Required | Description |
|---|---|---|---|
| `forgeUrl` | `string` | yes | Web origin of the forge, e.g. `https://gitea.example`. |
| `version` | `string` | yes |  |
| `workloadId` | `string` | yes | Id of the `runner` workload. |

#### Output (`RunnerState`)

| Field | Type | Required | Description |
|---|---|---|---|
| `activity` | `RunnerActivity` | yes | What the forge says a runner is doing right now. One of: `idle`, `active`, `offline`. |
| `draining` | `boolean` | yes | Accepting no new jobs. |
| `forgeUrl` | `string` | yes | Web origin of the forge, e.g. `https://gitea.example`. |
| `runnerId` | `integer or null` | no | Id the forge assigned at registration; absent once removed. |
| `version` | `string` | yes |  |
| `workloadId` | `string` | yes | Id of the `runner` workload. |

Errors: `anyhow::Error`
