# Manifest plugins (`orca-plugin.toml`)

For non-Rust or third-party integrations. A manifest registers an external MCP
server, whose tools orca federates into its MCP `tools/list` (never `/v1`), (stdio or HTTP/SSE) plus optional nav links and command aliases. No Rust,
no `plugin-toolkit`.

## The manifest

```toml
[plugin]
id                = "my-plugin"           # unique, lowercase, hyphenated
version           = "0.1.0"
tier              = "personal"            # personal | external | homelab
description       = "What this plugin does"
context_injection = "minimal"             # minimal | full

# ── MCP server (stdio) ──────────────────────────────────────────────
[plugin.mcp]
command = "node"
args    = ["/abs/path/to/dist/index.js"]

[plugin.mcp.env]
MY_API_KEY = ""   # projected from the secret backend at dial time

# ── MCP server (HTTP/SSE) — alternative to stdio ────────────────────
# [plugin.mcp]
# url       = "http://<host>:12050"       # or `urls = [...]` for LAN/TS fallbacks
# token_env = "MY_PLUGIN_TOKEN"

# ── Command aliases: short alias → MCP tool name ────────────────────
[plugin.commands]
run    = "my_plugin_run"
status = "my_plugin_status"

[[plugin.nav_links]]
href  = "/my-page"
label = "My Page"
```

The fields orca's manifest parser reads are `id` / `version` / `tier` /
`context_injection`, the `[plugin.mcp]` transport block, `[plugin.commands]`,
`[[plugin.nav_links]]`, `search_tools`, `[plugin.specs]`, and `[[uses]]`
(`projects/db/src/plugin_manifest.rs`, `PluginSection`). There is no agents
key.

Transport (`command`/`args`/`url`) lives in the manifest on disk; the host
re-reads it at dial time.

## Register

```bash
orca plugins create --source manifest --from ~/code/my-plugin/orca-plugin.toml
orca plugins list
orca plugins delete --id <id>
```

This is `POST /v1/plugins` with `source: manifest`
([reference](../api/plugins.md#plugins_create)); `--from` also takes the
manifest's TOML text. Credentials the MCP server needs
are secrets named `<plugin>.<key>`; each is set in the server's environment.

## Writing the MCP server (TypeScript)

```typescript
import { McpServer } from "@modelcontextprotocol/sdk/server/mcp.js";
import { StdioServerTransport } from "@modelcontextprotocol/sdk/server/stdio.js";
import { z } from "zod";

const server = new McpServer({ name: "my-plugin", version: "0.1.0" });

server.tool(
  "my_plugin_run",
  "Short description of what this tool does.",
  { input: z.string().describe("The input value") },
  async ({ input }) => ({ content: [{ type: "text", text: doWork(input) }] }),
);

await server.connect(new StdioServerTransport());
```
