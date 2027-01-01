# Orca Plugin System

Orca has two ways to extend the tool surface. Both are first-class.

1. **Native subprocess plugins** — a Rust crate built as a small binary that
   the daemon spawns and speaks to over a Unix socket (`plugin-proto` wire
   protocol, capability-delegated). This is the model for first-party
   integrations. The author depends on a single gateway crate,
   `plugin-toolkit`, registers tools with `#[orca::tool]`, and serves them via
   `plugin_toolkit::serve`. See
   [docs/plugin-authoring/README.md](docs/plugin-authoring/README.md) and
   [docs/plugin-loading.md](docs/plugin-loading.md).

2. **Manifest plugins (`orca-plugin.toml`)** — a registry entry that points at
   an external MCP server (stdio or HTTP/SSE) plus optional nav links, command
   aliases, and agents. Useful for non-Rust or out-of-process integrations.
   Manifest parsing lives in core (`db::plugin_manifest`), which reads the
   `orca-plugin.toml` at registration time.

## Quick start

```bash
orca plugins list                              # every plugin and its state
orca plugins create --source catalog --from <entry>
orca plugins create --source manifest --from ~/code/my-plugin/orca-plugin.toml
orca plugins updates create --id <id>          # update one plugin
orca plugins delete --id <id>
```

A plugin's credentials are secrets named `<plugin>.<key>`.

## Guides

- **[Writing an Orca plugin](docs/plugin-authoring/README.md)** — both the native
  subprocess model (`plugin-toolkit` + `#[orca::tool]` + `serve`) and the
  `orca-plugin.toml` manifest model.
- **[Plugin loading](docs/plugin-loading.md)** — how the daemon loads and
  runs plugins at runtime.

## First-party plugins

**Each first-party plugin is its own repository** under the
[`argyle-labs`](https://github.com/argyle-labs) org and registers with orca like
any other plugin. Most build as a native subprocess binary whose only orca
dependency is `plugin-toolkit`, spawned and driven at runtime by
`plugin-loader`. These standalone repos are the **canonical homes**.

### Infrastructure & hosts

| Plugin | Repo | Description |
|--------|------|-------------|
| `proxmox` | [argyle-labs/proxmox](https://github.com/argyle-labs/proxmox) | Proxmox VE — nodes/guests, cluster status, plus `cluster_roster` + `topology` ABI backends |
| `unraid` | [argyle-labs/unraid](https://github.com/argyle-labs/unraid) | Unraid host GraphQL — typed queries, endpoint registry, topology, schema-drift detection |
| `docker` | [argyle-labs/docker](https://github.com/argyle-labs/docker) | Docker Engine + Compose adapted into orca's containers domain |
| `dockge` | [argyle-labs/dockge](https://github.com/argyle-labs/dockge) | Dockge — self-hosted Docker Compose stack manager (plugin + deploy assets) |

### Web UI

| Plugin | Repo | Description |
|--------|------|-------------|
| `peacock` | [argyle-labs/peacock](https://github.com/argyle-labs/peacock) | The orca web UI — a SvelteKit 2 + Svelte 5 app (project at `peacock/ui/`). Registers `contract::web` and owns the root route `/`; orca core proxies unmatched `/` requests to its `peacock.render` tool in prod, or to its Vite dev server (`dev_upstream`) in dev. The `ui.enabled` DB setting gates the `/` owner at runtime; with no web plugin registered, orca is headless. |

### Storage

| Plugin | Repo | Description |
|--------|------|-------------|
| `nfs` | [argyle-labs/nfs](https://github.com/argyle-labs/nfs) | NFS `StorageBackend` with stale-mount self-heal (backend-only) |
| `smb` | [argyle-labs/smb](https://github.com/argyle-labs/smb) | SMB/CIFS `StorageBackend` for orca's storage domain (backend-only) |

### Media

| Plugin | Repo | Description |
|--------|------|-------------|
| `plex` | [argyle-labs/plex](https://github.com/argyle-labs/plex) | Self-hosted Plex with GPU hardware transcoding + orca lifecycle/diagnostics |
| `jellyfin` | [argyle-labs/jellyfin](https://github.com/argyle-labs/jellyfin) | Self-hosted Jellyfin with GPU hardware transcoding + orca lifecycle/diagnostics |
| `arr` | [argyle-labs/arr](https://github.com/argyle-labs/arr) | The *arr stack — Sonarr, Radarr, Prowlarr, Lidarr — in one plugin |

### AI, messaging & home

> The `model.*` registry and the model engine + provider backends (Claude,
> Ollama, LM Studio) live in **core** (`projects/model`). The entries below are
> the *local runner* service plugins.

| Plugin | Repo | Description |
|--------|------|-------------|
| `ollama` | [argyle-labs/ollama](https://github.com/argyle-labs/ollama) | Local LLM runner `ServiceBackend` (docker/podman/lxc/vm) |
| `lmstudio` | [argyle-labs/lmstudio](https://github.com/argyle-labs/lmstudio) | LM Studio local LLM runner `ServiceBackend` — host desktop app, OpenAI-compatible server on :1234 (connect+configure, no deploy) |
| `mcp` | [argyle-labs/mcp](https://github.com/argyle-labs/mcp) | Federates external MCP servers (stdio + HTTP/SSE) into orca's tool surface — an MCP client plugin. Distinct from the in-tree `mcp` crate (`projects/mcp`), which is orca's own MCP *serving* core (the long-lived `McpPool`). |
| `ntfy` | [argyle-labs/ntfy](https://github.com/argyle-labs/ntfy) | ntfy push notifications — a notifications backend + self-host deploy lifecycle |
| `homeassistant` | [argyle-labs/homeassistant](https://github.com/argyle-labs/homeassistant) | Home Assistant — lifecycle + entities/automations/service API |

> Per-service operator notes live in each plugin's own repo (e.g.
> `argyle-labs/jellyfin`, `argyle-labs/plex`, `argyle-labs/dockge`) — this repo
> documents only orca core.

## Registering agents from a plugin

Agents are a **core domain** (`projects/agents`). A plugin
contributes agents by calling `plugin_toolkit::agents::register(AgentRegistration
{ .. })`, which routes the `agents.register` capability into the core agents
domain — exactly like the `db` / `secret` / `storage` capabilities. See
[docs/plugin-authoring/agents-and-data.md](docs/plugin-authoring/agents-and-data.md)
for the full call.

To author a **new** plugin, create a standalone repo — see
[docs/plugin-authoring/README.md](docs/plugin-authoring/README.md).
