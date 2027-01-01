# BackupTargetProvider

Stores backup payloads in one place and prunes them by retention.

| Trait | Domain | Version | Feeds |
|---|---|---|---|
| `BackupTargetProvider` | `backup_target` | 1 | `backups` |

## Ops

### `available`

#### Args

None.

#### Output (`TargetLocation[]`)

Errors: `anyhow::Error`

### `backing_key`

#### Args

| Field | Type | Required | Description |
|---|---|---|---|
| `name` | `string` | yes |  |

#### Output (`string`)

Errors: `anyhow::Error`

### `default_retention`

#### Args

| Field | Type | Required | Description |
|---|---|---|---|
| `name` | `string` | yes |  |

#### Output (`Retention or null`)

| Field | Type | Required | Description |
|---|---|---|---|
| `keep_daily` | `integer or null` | no |  |
| `keep_hourly` | `integer or null` | no |  |
| `keep_last` | `integer or null` | no | Keep the N most recent regardless of age (e.g. `keep_last = 5`). |
| `keep_monthly` | `integer or null` | no |  |
| `keep_weekly` | `integer or null` | no |  |
| `keep_yearly` | `integer or null` | no |  |
| `max_total_bytes` | `integer or null` | no | Cap on the total on-disk size of this collection; oldest backups are pruned until the sum fits. |

Errors: —

### `default_schedule`

#### Args

| Field | Type | Required | Description |
|---|---|---|---|
| `name` | `string` | yes |  |

#### Output (`BackupSchedule or null`)

| Field | Type | Required | Description |
|---|---|---|---|
| `cron` | `string` | no |  |

Errors: —

### `fits`

#### Args

| Field | Type | Required | Description |
|---|---|---|---|
| `placement` | `Placement` | yes | A set of opaque placement labels describing where a workload runs, consulted by a target's `fits()` to decide whether to offer that target ([[topology-must-model-guest-services]]). It informs which targets are offered; it never gates a user's explicit choice. A plugin that manages a platform assigns the label it owns (e.g. the Proxmox plugin tags a host `"proxmox"`), and that plugin's target `fits()` is the code that interprets it. Labels are meaningful only to the `fits()` that checks for them ([[orca-core-generic-plugins-expose-functionality]]). |

#### Output (`boolean`)

Errors: —

### `open`

#### Args

| Field | Type | Required | Description |
|---|---|---|---|
| `name` | `string` | yes |  |

#### Output (`OpenReply`)

| Field | Type | Required | Description |
|---|---|---|---|
| `root` | `string` | yes |  |

Errors: `anyhow::Error`

### `refresh`

#### Args

| Field | Type | Required | Description |
|---|---|---|---|
| `name` | `string` | yes |  |

#### Output

None.

Errors: `anyhow::Error`

### `sync`

#### Args

| Field | Type | Required | Description |
|---|---|---|---|
| `name` | `string` | yes |  |

#### Output

None.

Errors: `anyhow::Error`
