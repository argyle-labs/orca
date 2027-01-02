# Plugin loading — the subprocess model

> Status: **Living doc.** How orca loads and talks to plugins at runtime.

orca is one binary that loads every capability at runtime. Each plugin is an
**independently built `argyle-labs` repo**; orca spawns it as a child process,
so installing, updating, or removing a plugin is a runtime operation on the
daemon. This is the mechanism behind the platform rule: core holds the
abstractions and registries, and every concrete capability is an external
plugin (`docs/CAPABILITY-REGISTRIES.md`).

**The model is subprocess-only.** A plugin is a child process of the orca
daemon, connected over a Unix-domain socket, speaking the `plugin-proto` wire
protocol. Each plugin runs in its own address space: plugins are
crash-isolated, libc/ABI-independent, and free to be written in any language
that can speak the protocol. Compatibility is a runtime protocol-version
handshake (below); the plugin binary and daemon interoperate only when their
protocol versions are identical.

---

## 1. The wire protocol (`plugin-proto`)

One Unix-domain socket carries both directions, length-prefixed JSON frames
(`projects/plugin-proto/src/lib.rs`). Tool args/results and capability
payloads travel as free-form JSON — the transport-dynamic boundary; per-tool
typing is validated *above* this layer against each tool's declared JSON
Schema.

| Frame | Direction | Meaning |
|---|---|---|
| `Hello` | plugin → orca | first frame: `{protocol, plugin, version, manifest, backends, schema, api_surfaces, inventory_count}`; `schema` is `null` for none |
| `Welcome` | orca → plugin | accepts handshake; lists host `capabilities` |
| `Invoke` | orca → plugin | run tool `{id, tool, args, caller, call_chain}`; `caller` is `null` without a verified identity |
| `Result` | plugin → orca | answer an `Invoke` `{id, ok, value, error, error_kind}` |
| `Cap` | plugin → orca | call a host capability `{id, cap, args, invoke}` |
| `CapResult` | orca → plugin | answer a one-shot `Cap` `{id, ok, value, error, error_kind}` |
| `CapStreamChunk` | orca → plugin | one chunk of a *streaming* `Cap` reply `{id, seq, data}` (`seq` 0 = head, ≥1 = body) |
| `CapStreamEnd` | orca → plugin | terminate a streaming `Cap` `{id, ok, error}` |
| `Log` | plugin → orca | structured log line (fire-and-forget) |
| `Shutdown` | orca → plugin | begin graceful shutdown |

The exact frame set is the `Frame` enum in
[`projects/plugin-proto/src/lib.rs`](../projects/plugin-proto/src/lib.rs): a
streaming capability (`http.stream`) answers one `Cap` with zero or more
`CapStreamChunk` frames followed by exactly one `CapStreamEnd`; every other
capability answers with a single `CapResult`.

`id` correlates request↔response *within each direction* (monotonic per
direction), so a plugin can have in-flight `Cap` calls while servicing an
`Invoke`. Frames are capped at `MAX_FRAME_BYTES` (64 MiB) to guard against a
hostile length prefix.

---

## 2. Compatibility — exact protocol match

Compatibility is a single runtime check at the handshake. `plugin-proto`
exports the protocol version (`PROTOCOL_VERSION`) and `check_protocol`
(`projects/plugin-proto/src/lib.rs`); a plugin and daemon interoperate only
when their protocol versions are identical. Any other version is refused with
a typed `IncompatibleProtocol` naming both versions.

- There is no cross-version compatibility: every plugin is rebuilt on the
  toolkit that matches the daemon.
- The daemon's `Welcome` must offer every capability in
  `plugin_toolkit::abi::REQUIRED_CAPABILITIES` (`lxc.exec`, `lxc.push`,
  `privileged.apply`, `tool.call`); a plugin refuses to start otherwise.
- The plugin also reports its own `version` (semver) and `plugin` name in
  `Hello` for the catalog/diagnostics; those are informational, not gates.

---

## 3. Lifecycle — spawn, handshake, dispatch

Daemon side (`projects/plugin-loader/src/supervisor.rs`):

1. **Spawn** the plugin process and hand it a socket to connect back on.
2. **Handshake** — read `Hello`, require the exact protocol version, reply `Welcome` with
   the host capability list. On mismatch, refuse cleanly and reap the child.
3. **Register** the plugin's `manifest` tools and `backends` into the loader's
   runtime registry; apply its declared SQL `schema` if present.
4. **Dispatch** — route matching tool calls as `Invoke` frames; stream
   `Cap` requests back to the capability handler; forward `Log` frames.
5. **Unload/crash** — reverse every registration so a dead plugin never
   leaves a stale backend or tool pointing at a closed socket. A subprocess
   crash takes down only that plugin.

Plugin side: `Plugin::serve`, over `plugin-toolkit`'s serve loop
(`projects/plugin-toolkit/src/serve.rs`) connects the orca-provided socket
(`$ORCA_PLUGIN_SOCKET`), sends `Hello`, awaits and checks `Welcome`, then
runs the `Invoke → dispatch → Result` loop until `Shutdown`. A plugin author
never hand-writes this loop — the typed `Plugin` builder
(`projects/plugin-toolkit/src/plugin.rs`) declares the plugin's facets and its
`.serve()` drives the whole `fn main()`. The author only implements
tool handlers; the serve loop handles framing, correlation, and the capability
round-trips.

### One registry, one namespace

orca's built-in tool registry is a frozen `OnceLock<ToolCache>` populated
once from `inventory::iter` at link time — no runtime insertion, by design.
Dynamically loaded plugins live in the loader's own `RwLock` registry, and
`plugin_loader::dispatch` fronts both (runtime first, static fallback) so
callers see one tool namespace regardless of where a tool comes from.

---

## 4. Capability delegation — plugins stay thin

A plugin links no HTTP client, no database, no secret store. It calls **back
into the daemon** via `Cap` frames. The daemon serves a fixed set — the
`CAPABILITIES` const in
[`projects/plugin-loader/src/capability.rs`](../projects/plugin-loader/src/capability.rs),
advertised in the handshake `Welcome`: `db.op`, `secret.op`, `http.request`,
`http.stream`, and `agents.register`.

- `db.op` → the DB CRUD surface (`DbOp` `List`/`Get`/`Upsert`/`Delete`). A
  plugin's own data uses its namespaced tables; the fixed orca **core** tables
  (`mcp_servers`, `mcp_tool_mappings`, `openapi_specs`, `plugins`,
  `plugin_credentials`) are reached through the same `db.op` cap with the
  **empty-namespace convention** — see `plugin_toolkit::core_tables` in
  [`plugin-authoring/`](plugin-authoring/README.md).
- `secret.op` → the secret backend op surface: named secrets, and the secrets of
  the plugin's own instances ([reading an instance secret](plugin-authoring/toolkit-capabilities.md#reading-an-instance-secret)).
- `http.request` → a **buffered** request/response (`plugin_toolkit::client`'s
  `send` / `get` / `post_json`).
- `http.stream` → a **streaming** response body — the `ByteStream` /
  `EventStream` surface (`stream` / `events`), delivered as capability
  stream-frames so the plugin never buffers a large body host-side.

Domain registration rides the same `Cap` channel. Just as `db.op` / `secret.op`
delegate into a core domain, a plugin contributes into the **core agents domain**
(`projects/agents`) via the `agents.register` capability: the host arm in
`projects/plugin-loader/src/capability.rs` decodes an `AgentRegistration` and calls
`agents::registry::register_from_json(...)`, which builds a provider and calls
`agents::register_provider`. Agents are a core domain like every other capability
domain — nothing lives in `projects/plugins`. See
[`plugin-authoring/`](plugin-authoring/README.md) for the plugin-side call.

Consumers of these caps never see reqwest or `futures_util`: the plugin builds an
orca `Request` and reads an orca `Response`/`Stream`, and the reqwest/TLS stack
stays in core. **Re-export is not abstraction** — the orca-owned seam is the
boundary, not a renamed passthrough. This is what makes plugins **thin by
architecture**: every heavy dependency lives in core and is reached over the
socket, so a plugin ships as a small binary that speaks JSON.

---

## 5. Authoring

This doc is the *mechanism*. To build a plugin — project layout, `serve()`,
declaring tools, and the `orca-plugin.toml` manifest for third-party MCP
servers — see `docs/plugin-authoring/`.
