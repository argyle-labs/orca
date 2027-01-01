# BackupProvider

Captures one kind of service's data as a backup payload and restores it.

| Trait | Domain | Version | Feeds |
|---|---|---|---|
| `BackupProvider` | `backup_kind` | 1 | `backups` |

## Ops

### `backup`

#### Args

| Field | Type | Required | Description |
|---|---|---|---|
| `instance` | `string` | yes |  |
| `payload_dir` | `string` | yes |  |

#### Output (`BackupOutcome`)

| Field | Type | Required | Description |
|---|---|---|---|
| `checksum` | `string or null` | no | Optional integrity checksum over the payload (provider-defined algorithm). |
| `note` | `string or null` | no | Free-form note on what was captured (paths, strategy, …). |
| `unchanged` | `boolean` | no | Nothing changed since the latest backup of this instance. The store discards the slot instead of committing it, and the target is not synced. |

Errors: `anyhow::Error`

### `instances`

#### Args

None.

#### Output (`string[]`)

Errors: `anyhow::Error`

### `layout`

#### Args

| Field | Type | Required | Description |
|---|---|---|---|
| `instance` | `string` | yes |  |

#### Output (`string[]`)

Errors: —

### `restore`

#### Args

| Field | Type | Required | Description |
|---|---|---|---|
| `instance` | `string` | yes |  |
| `payload_dir` | `string` | yes |  |

#### Output

None.

Errors: `anyhow::Error`
