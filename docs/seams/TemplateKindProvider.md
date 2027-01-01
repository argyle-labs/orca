# TemplateKindProvider

Renders one kind of config template for an instance and applies it.

| Trait | Domain | Version | Feeds |
|---|---|---|---|
| `TemplateKindProvider` | `template_kind` | 1 | — |

## Ops

### `apply`

#### Args

| Field | Type | Required | Description |
|---|---|---|---|
| `credentials` | `CredentialSlotRef[]` | no |  |
| `dryRun` | `boolean` | no |  |
| `instance_id` | `string` | yes |  |
| `layer` | `TemplateLayer` | yes | One of: `workload`, `host`, `unknown`. |
| `rendered` | `RenderedPayload` | yes |  |
| `target` | `TargetDescriptor` | yes |  |
| `template` | `TemplateRef` | yes |  |

#### Output (`ApplyOutcome`)

| Field | Type | Required | Description |
|---|---|---|---|
| `detail` | `any` | no |  |
| `executed` | `boolean` | yes |  |

Errors: `anyhow::Error`

### `decl`

#### Args

None.

#### Output (`TemplateKindDecl`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `string` | yes |  |
| `layers` | `TemplateLayer[]` | no | One of: `workload`, `host`, `unknown`. |
| `params_schema` | `any` | no |  |
| `runtimes` | `string[]` | no |  |
| `unsupported_fields` | `string[]` | no |  |

Errors: `anyhow::Error`

### `destroy`

#### Args

| Field | Type | Required | Description |
|---|---|---|---|
| `dryRun` | `boolean` | no |  |
| `instance_id` | `string` | yes |  |
| `target` | `TargetDescriptor` | yes |  |

#### Output (`ApplyOutcome`)

| Field | Type | Required | Description |
|---|---|---|---|
| `detail` | `any` | no |  |
| `executed` | `boolean` | yes |  |

Errors: `anyhow::Error`

### `render`

#### Args

| Field | Type | Required | Description |
|---|---|---|---|
| `credentials` | `CredentialSlotRef[]` | no |  |
| `instance_id` | `string` | yes |  |
| `layer` | `TemplateLayer` | yes | One of: `workload`, `host`, `unknown`. |
| `overrides` | `any` | no |  |
| `target` | `TargetDescriptor` | yes |  |
| `template` | `TemplateRef` | yes |  |
| `template_body` | `any` | yes |  |

#### Output (`RenderedPayload`)

| Field | Type | Required | Description |
|---|---|---|---|
| `native` | `any` | yes |  |
| `plan` | `PlanStep[]` | no |  |

Errors: `anyhow::Error`

### `status`

#### Args

| Field | Type | Required | Description |
|---|---|---|---|
| `instance_id` | `string` | yes |  |
| `target` | `TargetDescriptor` | yes |  |

#### Output (`StatusOutcome`)

| Field | Type | Required | Description |
|---|---|---|---|
| `detail` | `any` | no |  |
| `healthy` | `boolean` | yes |  |

Errors: `anyhow::Error`
