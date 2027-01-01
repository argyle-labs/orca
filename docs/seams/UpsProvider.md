# UpsProvider

Reads UPS state and sets when the host shuts down on battery.

| Trait | Domain | Version | Feeds |
|---|---|---|---|
| `UpsProvider` | `ups` | 1 | — |

## Ops

### `config_get`

#### Args

| Field | Type | Required | Description |
|---|---|---|---|
| `id` | `string or null` | no | Restrict to a single UPS id within the provider(s). `None` = all UPSes. |
| `provider` | `string or null` | no | Restrict to a single provider by registry name. `None` = all providers. |

#### Output (`UpsConfig[]`)

Errors: `anyhow::Error`

### `config_set`

#### Args

| Field | Type | Required | Description |
|---|---|---|---|
| `battery_level` | `integer or null` | no | Battery-charge percent threshold that triggers shutdown (apcupsd `BATTERYLEVEL`). |
| `id` | `string` | yes | UPS id this config applies to (matches [`UpsState::id`]). |
| `kill_power` | `boolean or null` | no | Cut UPS power after the OS halts, so the UPS actually powers off and re-powers when mains return (apcupsd `KILLPOWER` / NUT `killpower`). |
| `low_runtime_ms` | `integer or null` | no | Runtime-remaining threshold that triggers shutdown, in **milliseconds** (apcupsd `MINUTES`, converted at the edge). |
| `on_battery_timeout_ms` | `integer or null` | no | Time on battery before forcing shutdown regardless of charge, in **milliseconds** (apcupsd `TIMEOUT`; `0` = disabled). |
| `shutdown_cmd` | `string or null` | no | The command run to shut this host down on a critical UPS event (NUT `SHUTDOWNCMD`). Providers that manage this expose it; others leave `None`. |

#### Output (`UpsConfigOutcome`)

| Field | Type | Required | Description |
|---|---|---|---|
| `id` | `string` | yes | UPS id the config was applied to. |
| `message` | `string` | yes | Human-readable result (what changed, or why it couldn't be). |
| `ok` | `boolean` | yes | Whether the change applied successfully. |
| `provider` | `string` | yes | Provider that applied it. |
| `restart_required` | `boolean` | no | The change needs a service/host restart to take effect. |

Errors: `anyhow::Error`

### `state`

#### Args

| Field | Type | Required | Description |
|---|---|---|---|
| `id` | `string or null` | no | Restrict to a single UPS id within the provider(s). `None` = all UPSes. |
| `provider` | `string or null` | no | Restrict to a single provider by registry name. `None` = all providers. |

#### Output (`UpsState[]`)

Errors: `anyhow::Error`
