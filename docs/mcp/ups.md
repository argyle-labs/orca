# ups

## `ups.config`

Read UPS power/shutdown config (thresholds, kill-power) across every provider.

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `id` | `string or null` | no | Restrict to a single UPS id within the provider(s). `None` = all UPSes. |
| `provider` | `string or null` | no | Restrict to a single provider by registry name. `None` = all providers. |

## `ups.configure`

Apply a UPS config (thresholds, kill-power) to one UPS via its provider.

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `config` | `UpsConfig` | yes | The configuration to apply (only set fields are changed). |
| `provider` | `string` | yes | Provider registry name that owns the UPS. |

## `ups.state`

Read live UPS state (battery charge/runtime, load, on-battery) across every provider.

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `id` | `string or null` | no | Restrict to a single UPS id within the provider(s). `None` = all UPSes. |
| `provider` | `string or null` | no | Restrict to a single provider by registry name. `None` = all providers. |
