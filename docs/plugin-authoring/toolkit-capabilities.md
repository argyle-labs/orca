# Toolkit capabilities & exposed surface

A native plugin links **no** `reqwest`, `rustls`, `tokio`, `futures`, or
`chrono`. Everything heavy lives host-side and is reached over a **capability**;
the plugin only ever sees the orca-owned type at the seam. This page lists what
the toolkit exposes.

## Host capabilities

The daemon offers these to a plugin over the socket; the toolkit wraps each as a
plain Rust call. "Re-export is not abstraction" — the plugin builds an orca
`Request` / row / secret ref, never the crate underneath.

| Capability | Reached via | Purpose |
|---|---|---|
| `http.request` | `plugin_toolkit::client::Client` | buffered HTTP |
| `http.stream` | `Client::stream` / `Client::events` | byte / SSE streams |
| `db.op` | `plugin_toolkit::runtime` (via `endpoint_resource!`) and `core_tables` | namespaced + core tables |
| `secret.op` | resolved host-side; a plugin *provides* a backend (see [backends](backends.md)) | secret resolution |
| `agents.register` | `plugin_toolkit::agents::register` | contribute agents/hooks/skills |

### Namespace confinement

A plugin's capability calls are **confined to its own namespace**. The daemon
binds every session to the plugin's authoritative id (the install-dir filename,
validated against the handshake) and scopes `db.op`/`secret.op` to it:

- `db.op` may only touch the plugin's `plug__<id>__*` tables — the `namespace`
  field must equal the plugin's id. (Core tables use the empty-namespace
  convention below and are reached via `core_tables`.)
- `secret.op` may only touch secrets named `<id>` or `<id>.…` — build names with
  `plugin_toolkit::secrets::scoped_name` so `provider` == your plugin id.

A plugin therefore cannot read or write another plugin's tables or secrets. (This
is currently *warn-first*: a cross-namespace access is logged and allowed for one
release, then rejected — keep your `provider`/`namespace` equal to your plugin id
to stay compatible.)

> **Operator boundary.** The `plugin.data.*` MCP verbs are a separate,
> **operator/admin-scoped** surface: an operator manages *any* plugin's stored
> data by passing its `id`. That path is intentionally *not* confined to a
> calling domain — it is gated by operator auth, not by plugin identity. The
> confinement above applies only to the plugin-initiated capability channel.

## Exposed toolkit tools & macros

The gateway is one import: `use plugin_toolkit::prelude::*;`. What it gives you:

| Item | Kind | What it does |
|---|---|---|
| `#[orca_tool]` | attr macro | register an async tool ([registering tools](registering-tools.md)) |
| `#[endpoint_tool]` | attr macro | sugar: args-struct + `#[orca_tool]` wrapper |
| `#[endpoint_resource]` | attr macro | CRUD resource + table ([CRUD](endpoint-resource-crud.md)) |
| `#[orca_struct]` / `#[orca_struct(args)]` | attr macro | serde + schemars + `clap` on a type/arg-struct |
| `#[orca_error]` | attr macro | error enum with `#[orca(display=…, from)]` |
| `#[orca_async]` | attr macro | implement a core async trait with plain `async fn` |
| `ToolCtx`, `JsonAny` | types | the tool context + typed-JSON value |
| `Result`, `anyhow`, `bail`, `Context` | re-exports | the plugin error surface (`anyhow`) |
| `json!` | macro | ad-hoc JSON (test fixtures; real payloads are typed) |
| `Route`, `Routes`, `resolve_reachable` | types/fn | per-instance base-URL fallback |
| `lifecycle::{run, stdout_string, timestamp}` | fns | exec / backup-stamp boilerplate |
| `sha256_hex`, `tracing` | fns/macros | hashing, structured logging |
| `http`, `graphql`, `openapi`, `ApiClientBuilder` | modules | transport primitives |

Authority: [`../../projects/plugin-toolkit/src/prelude.rs`](../../projects/plugin-toolkit/src/prelude.rs)
(the only import a plugin source file writes — if something isn't in the prelude,
treat it as nonexistent from the plugin's perspective).

### The serve loop (the `Plugin` builder, from the crate root)

`fn main()` is a short chain on `plugin_toolkit::plugin::Plugin` —
`.tools(..)`, `.service(..)`, `.storage(..)`, `.replication(..)`, `.unit(..)`,
etc., terminated by `.serve()`:
[`../../projects/plugin-toolkit/src/plugin.rs`](../../projects/plugin-toolkit/src/plugin.rs).
See [Native plugin](native-plugin.md).

## HTTP (`client`)

```rust
use plugin_toolkit::client::{Client, Request};

let http = Client::new();
let resp = http.get("https://host/System/Info")?;          // buffered GET
let resp = http.post_json("https://host/Items", &body)?;   // buffered POST
let resp = http.send(Request::new("PUT", url).json(&body)?)?;
if resp.is_success() { let v: MyType = resp.json()?; }

let mut bytes  = http.stream(Request::new("GET", url))?;   // ByteStream (no host buffer)
let mut events = http.events(Request::new("GET", sse_url))?; // EventStream (SSE)
```

`ByteStream` / `EventStream` own their own `next()` — the orca equivalent of
draining reqwest's `bytes_stream()`, so a plugin never names `futures`'s
`StreamExt`. Source:
[`../../projects/plugin-toolkit/src/client.rs`](../../projects/plugin-toolkit/src/client.rs).

## Long-lived child process (`process`)

Drive a line-oriented peer (e.g. a JSON-RPC subprocess) through
`plugin_toolkit::process::Command` — the plugin-facing surface is
`request` (correlated round-trip) / `notify` (fire-and-forget) / `kill` (also
killed on drop). Never name the runtime's process API.

## Core tables (`core_tables`)

A plugin's own data lives in **namespaced** tables. A fixed set of orca-owned
core tables (`mcp_servers`, `mcp_tool_mappings`, `openapi_specs`, `plugins`,
`plugin_credentials`) is reached through `plugin_toolkit::core_tables::*`:

```rust
use plugin_toolkit::core_tables::{mcp_servers, plugins};
let servers = mcp_servers::list()?;   // enabled, sorted by name
mcp_servers::upsert(&server)?;
```

Same `db.op` capability sink as namespaced data, using the empty-namespace
convention (`""` + a literal core table name). The `DbOp` surface carries only
`List`/`Get`/`Upsert`/`Delete`; accessors filter and sort in Rust.

## Build-time client codegen (`build.rs`)

If the plugin wraps a documented HTTP / GraphQL API, generate a typed client from
its spec instead of hand-writing untyped calls:

```rust
fn main() {
    plugin_toolkit_build::openapi::generate_all("specs", "jellyfin_client");
    // or: plugin_toolkit_build::graphql::generate("schema", "queries");
}
```

`plugin-toolkit-build` rewrites generated crate paths to `::plugin_toolkit::*`,
so the plugin never depends on `progenitor` / `graphql_client_codegen`, and the
generated client issues requests through the `http.request` capability.

## Host directory roots

`plugin_toolkit::host_paths` is the one validator for host directories a plugin
manages (stack roots, discovery roots, data roots). The protected-path rules
(`DENIED_ROOTS`, `DENIED_ENTRIES` such as `.ssh` and `.aws`, bare home
directories, credential entries inside a candidate) live in `utils::host_paths`
and are shared with the deploy-target bind-mount check.

- `allowed_parents(extra)` returns `/opt` and `/srv` (when they exist) plus the
  caller's `extra` parents. An `extra` that is relative, dotted, empty or `/`
  is an error; one that does not exist on the host is skipped; if none exist the
  call fails. `/mnt`, `/media`, `/data` and `/home` are never default: a plugin
  that needs them passes them as `extra`.
- `validate_root(kind, root, allowed)` returns a `ValidatedRoot` only when the
  root is an existing directory, clean (absolute, no `.`/`..`/NUL), strictly
  inside an allowed parent, not protected, not a bind mount of another path
  (Linux, `/proc/self/mountinfo`), and reached through no symlink below the
  allowed parent (the parent itself may be a symlink). `validate_planned_root`
  is the same for a root that may not exist yet; its existing part is checked.
- `valid_roots` / `valid_planned_roots` re-check stored roots and return the
  canonical `ValidatedRoot`s plus the errors of the ones dropped; use only the
  returned paths.
- `canonical_in_roots(dir, &[ValidatedRoot])` is the canonical `dir` when it is
  a directory strictly inside one of the roots. Only `validate_*` makes a
  `ValidatedRoot`.
- `open_beneath(root, rel)` / `ValidatedRoot::open(rel)` open `rel` one
  component at a time with `openat(O_NOFOLLOW)` from the root's fd, so what was
  checked is what is read. `files.*` uses the same function.

Checking a path and opening it later is racy; open through `open_beneath` where
the content matters.
