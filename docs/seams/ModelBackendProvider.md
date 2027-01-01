# ModelBackendProvider

Runs prompts against a model server.

| Trait | Domain | Version | Feeds |
|---|---|---|---|
| `ModelBackendProvider` | `model_backend` | 1 | `models` |

## Ops

### `catalog`

#### Args

`CatalogQuery`

#### Output (`ModelOffer[]`)

Errors: `anyhow::Error`

### `chat`

#### Args

| Field | Type | Required | Description |
|---|---|---|---|
| `api_key` | `string or null` | no |  |
| `messages` | `PromptMessage[]` | yes |  |
| `model` | `string` | yes |  |
| `system` | `string` | yes |  |
| `tools` | `ToolDef[]` | yes |  |

#### Output (`ChatReply`)

| Field | Type | Required | Description |
|---|---|---|---|
| `input_tokens` | `integer (uint32)` | yes |  |
| `output_tokens` | `integer (uint32)` | yes |  |
| `stop` | `ChatStop` | yes | One of: `end_turn`, `tool_use`, `max_tokens`. |
| `text` | `string` | yes |  |
| `tool_calls` | `ToolCall[]` | yes |  |

Errors: `anyhow::Error`
