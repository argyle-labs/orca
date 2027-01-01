# AccountProvider

Creates, rotates and removes a login on a unit that an orca account holds.

| Trait | Domain | Version | Feeds |
|---|---|---|---|
| `AccountProvider` | `account` | 1 | `accounts` |

## Ops

### `apply_consumer`

#### Args

| Field | Type | Required | Description |
|---|---|---|---|
| `dryRun` | `boolean` | no |  |
| `holding` | `ConsumerDecl` | yes |  |
| `rollback` | `boolean` | no |  |
| `secret` | `string or null` | no |  |

#### Output (`AccountOutcome`)

| Field | Type | Required | Description |
|---|---|---|---|
| `detail` | `any` | no |  |
| `executed` | `boolean` | yes |  |
| `generated` | `string or null` | no |  |
| `restored` | `boolean or null` | no |  |

Errors: `anyhow::Error`

### `consumers`

#### Args

| Field | Type | Required | Description |
|---|---|---|---|
| `account` | `AccountRef or null` | no |  |

#### Output (`ConsumerDecl[]`)

Errors: `anyhow::Error`

### `create`

#### Args

| Field | Type | Required | Description |
|---|---|---|---|
| `account` | `AccountRef` | yes |  |
| `dryRun` | `boolean` | no |  |
| `kind` | `AccountKind` | yes | One of: `os_user`, `app_user`, `api_key`, `service_token`, `ssh_key`, `unknown`. |
| `roles` | `string[]` | no |  |
| `secret` | `string or null` | no |  |

#### Output (`AccountOutcome`)

| Field | Type | Required | Description |
|---|---|---|---|
| `detail` | `any` | no |  |
| `executed` | `boolean` | yes |  |
| `generated` | `string or null` | no |  |
| `restored` | `boolean or null` | no |  |

Errors: `anyhow::Error`

### `decl`

#### Args

None.

#### Output (`AccountDecl`)

| Field | Type | Required | Description |
|---|---|---|---|
| `account_kinds` | `AccountKind[]` | no | One of: `os_user`, `app_user`, `api_key`, `service_token`, `ssh_key`, `unknown`. |
| `capabilities` | `KindCapabilities[]` | no |  |
| `unit_kinds` | `string[]` | no |  |

Errors: `anyhow::Error`

### `delete`

#### Args

| Field | Type | Required | Description |
|---|---|---|---|
| `account` | `AccountRef` | yes |  |
| `dryRun` | `boolean` | no |  |

#### Output (`AccountOutcome`)

| Field | Type | Required | Description |
|---|---|---|---|
| `detail` | `any` | no |  |
| `executed` | `boolean` | yes |  |
| `generated` | `string or null` | no |  |
| `restored` | `boolean or null` | no |  |

Errors: `anyhow::Error`

### `detail`

#### Args

| Field | Type | Required | Description |
|---|---|---|---|
| `account` | `AccountRef` | yes |  |

#### Output (`AccountInfo or null`)

| Field | Type | Required | Description |
|---|---|---|---|
| `enabled` | `boolean` | no |  |
| `kind` | `AccountKind` | no | One of: `os_user`, `app_user`, `api_key`, `service_token`, `ssh_key`, `unknown`. |
| `managed` | `boolean` | no |  |
| `name` | `string` | no |  |
| `roles` | `string[]` | no |  |
| `unit_id` | `string (uuid)` | no |  |

Errors: `anyhow::Error`

### `list`

#### Args

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `AccountKind or null` | no | One of: `os_user`, `app_user`, `api_key`, `service_token`, `ssh_key`, `unknown`. |
| `unit_id` | `string (uuid)` | yes |  |

#### Output (`AccountInfo[]`)

Errors: `anyhow::Error`

### `regenerate`

#### Args

| Field | Type | Required | Description |
|---|---|---|---|
| `account` | `AccountRef` | yes |  |
| `dryRun` | `boolean` | no |  |
| `min_len` | `integer (uint)` | no |  |

#### Output (`AccountOutcome`)

| Field | Type | Required | Description |
|---|---|---|---|
| `detail` | `any` | no |  |
| `executed` | `boolean` | yes |  |
| `generated` | `string or null` | no |  |
| `restored` | `boolean or null` | no |  |

Errors: `anyhow::Error`

### `set_secret`

#### Args

| Field | Type | Required | Description |
|---|---|---|---|
| `account` | `AccountRef` | yes |  |
| `dryRun` | `boolean` | no |  |
| `rollback` | `boolean` | no |  |
| `secret` | `string or null` | no |  |

#### Output (`AccountOutcome`)

| Field | Type | Required | Description |
|---|---|---|---|
| `detail` | `any` | no |  |
| `executed` | `boolean` | yes |  |
| `generated` | `string or null` | no |  |
| `restored` | `boolean or null` | no |  |

Errors: `anyhow::Error`

### `update`

#### Args

| Field | Type | Required | Description |
|---|---|---|---|
| `account` | `AccountRef` | yes |  |
| `dryRun` | `boolean` | no |  |
| `enabled` | `boolean or null` | no |  |
| `roles` | `array or null` | no |  |

#### Output (`AccountOutcome`)

| Field | Type | Required | Description |
|---|---|---|---|
| `detail` | `any` | no |  |
| `executed` | `boolean` | yes |  |
| `generated` | `string or null` | no |  |
| `restored` | `boolean or null` | no |  |

Errors: `anyhow::Error`

### `verify`

#### Args

| Field | Type | Required | Description |
|---|---|---|---|
| `account` | `AccountRef` | yes |  |
| `secret` | `string` | yes |  |

#### Output (`VerifyOutcome`)

| Field | Type | Required | Description |
|---|---|---|---|
| `detail` | `any` | no |  |
| `matches` | `boolean` | yes |  |

Errors: `anyhow::Error`

### `verify_consumer`

#### Args

| Field | Type | Required | Description |
|---|---|---|---|
| `holding` | `ConsumerDecl` | yes |  |
| `secret` | `string` | yes |  |

#### Output (`VerifyOutcome`)

| Field | Type | Required | Description |
|---|---|---|---|
| `detail` | `any` | no |  |
| `matches` | `boolean` | yes |  |

Errors: `anyhow::Error`
