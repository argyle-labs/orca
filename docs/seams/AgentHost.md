# AgentHost

An agent host on this system, such as Claude Code: where it keeps its config and memory, and whether orca's agents are installed in it.

| Trait | Domain | Version | Feeds |
|---|---|---|---|
| `AgentHost` | `agent_host` | 1 | — |

## Ops

### `detect`

#### Args

| Field | Type | Required | Description |
|---|---|---|---|
| `home` | `string` | yes | The user's home directory. |
| `memoryDir` | `string` | yes | The directory orca keeps per-project memory in. |

#### Output (`AgentHostDetection`)

| Field | Type | Required | Description |
|---|---|---|---|
| `configDir` | `string or null` | no | The host's configuration directory. |
| `installed` | `boolean` | yes |  |

Errors: `anyhow::Error`

### `materialize`

#### Args

| Field | Type | Required | Description |
|---|---|---|---|
| `agents` | `AgentRole[]` | no |  |
| `hooks` | `AgentHook[]` | no |  |
| `instructions` | `string` | no | Global instructions, markdown. |
| `mcpServers` | `McpServer[]` | no |  |
| `permissions` | `AgentPermissions` | no | Tool permission rules. |
| `plugins` | `PluginToggle[]` | no |  |
| `scope` | `AgentHostScope` | yes | Where on this machine an agent host is set up. |

#### Output (`AgentHostPlan`)

| Field | Type | Required | Description |
|---|---|---|---|
| `changes` | `AgentHostChange[]` | no |  |

Errors: `anyhow::Error`

### `mcp_servers`

#### Args

| Field | Type | Required | Description |
|---|---|---|---|
| `home` | `string` | yes | The user's home directory. |
| `memoryDir` | `string` | yes | The directory orca keeps per-project memory in. |

#### Output (`McpServer[]`)

Errors: `anyhow::Error`

### `remove`

#### Args

| Field | Type | Required | Description |
|---|---|---|---|
| `agents` | `AgentRole[]` | no |  |
| `hooks` | `AgentHook[]` | no |  |
| `instructions` | `string` | no | Global instructions, markdown. |
| `mcpServers` | `McpServer[]` | no |  |
| `permissions` | `AgentPermissions` | no | Tool permission rules. |
| `plugins` | `PluginToggle[]` | no |  |
| `scope` | `AgentHostScope` | yes | Where on this machine an agent host is set up. |

#### Output (`AgentHostPlan`)

| Field | Type | Required | Description |
|---|---|---|---|
| `changes` | `AgentHostChange[]` | no |  |

Errors: `anyhow::Error`

### `status`

#### Args

| Field | Type | Required | Description |
|---|---|---|---|
| `agents` | `AgentRole[]` | no |  |
| `hooks` | `AgentHook[]` | no |  |
| `instructions` | `string` | no | Global instructions, markdown. |
| `mcpServers` | `McpServer[]` | no |  |
| `permissions` | `AgentPermissions` | no | Tool permission rules. |
| `plugins` | `PluginToggle[]` | no |  |
| `scope` | `AgentHostScope` | yes | Where on this machine an agent host is set up. |

#### Output (`AgentHostStatus`)

| Field | Type | Required | Description |
|---|---|---|---|
| `agentsDir` | `string or null` | no |  |
| `host` | `string` | yes |  |
| `installed` | `boolean` | yes |  |
| `instructionsPath` | `string or null` | no | Where the global instructions are written; absent until they are. |
| `mcpRegistered` | `boolean` | yes |  |

Errors: `anyhow::Error`
