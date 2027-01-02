# Out-of-process, capability-delegated plugins

> Status: **Design record.** The rationale behind the subprocess plugin
> architecture. For the runtime mechanism (wire frames, handshake, loader
> lifecycle) see [`plugin-loading.md`](plugin-loading.md).

## Design goals

A plugin always runs under the orca daemon, so it links **almost nothing** and
delegates every heavy capability back to the daemon over a socket. Running each
plugin as its own subprocess buys four properties directly:

1. **Crash isolation.** A plugin fault takes down only that child process. The
   supervisor logs the fault and respawns; the daemon keeps running.
2. **libc independence.** A plugin process talks to the daemon over JSON on a
   socket, so a plugin binary loads next to any daemon regardless of glibc/musl
   — builds reduce to arch, or a single portable binary.
3. **Explicit versioning.** The handshake requires an identical wire-protocol
   version, so a plugin built on a different toolkit is refused up front
   instead of misreading frames.
4. **Small footprint.** The heavy async/TLS/HTTP/DB stack lives once in the
   daemon; a plugin that delegates its I/O carries only its own logic, generated
   types, and serde. (See *Thin by architecture*, below, for how far this
   reaches today.)

## Model

```
        ┌─────────────────────── orca daemon ───────────────────────┐
        │  plugin supervisor    capability host    tool registry     │
        └───────▲───────────────────▲──────────────────┬────────────┘
                │ spawn / health     │ cap requests     │ tool invoke
                │                     │ (plugin→orca)    │ (orca→plugin)
        ┌───────┴─────────────────────────────────────▼────────────┐
        │  plugin process (thin)   UDS  ⇄  length-prefixed JSON     │
        │  logic + generated types + serde. NO tokio/rustls/reqwest │
        └───────────────────────────────────────────────────────────┘
```

- orca **spawns** each installed plugin as a child process and connects a
  per-plugin **Unix domain socket** (abstract namespace on Linux, temp path on
  macOS). One socket, bidirectional, one plugin per process.
- The plugin performs **no direct I/O**. HTTP, TLS, DB, secrets, transport
  (Socket.IO/WS), and logging are **host capabilities**: the plugin sends a
  capability request over the socket, orca executes it with its single copy of
  the runtime, and returns the result.
- The daemon calls a plugin's **tools** over the same socket (orca→plugin);
  the plugin calls **capabilities** over it (plugin→orca). Both are just
  messages, multiplexed by direction + id.

## Wire protocol

Framing: `u32` little-endian length prefix + a JSON object. JSON keeps the
transport debuggable, and `ToolDef`/`BackendDef`/args/results all travel as JSON
strings. (MessagePack is a drop-in later optimization.)

Every frame is a variant of the `Frame` enum in
[`projects/plugin-proto/src/lib.rs`](../projects/plugin-proto/src/lib.rs)
(`#[serde(tag = "kind", rename_all = "snake_case")]`, so a Rust variant
`Invoke` is `"kind": "invoke"` on the wire). orca → plugin carries `Invoke`,
`CapResult`, `CapStreamChunk`, `CapStreamEnd`, `Welcome`, and `Shutdown`;
plugin → orca carries `Hello`, `Result`, `Cap`, and `Log`. `id` correlates
request/response in each direction independently, and `Invoke` and `Cap` can be
in flight concurrently (the daemon and plugin are both async); ids are
per-direction monotonic. The frame catalog and per-frame semantics are
tabulated in [`plugin-loading.md`](plugin-loading.md).

### Handshake

On connect the plugin sends a `Hello` (its protocol semver, plugin name and
version, tool `manifest`, `backends`, declared SQL `schema`, `api_surfaces`,
and `inventory_count`, the number of `#[orca::tool]`s linked into the binary);
orca refuses a `Hello` whose `inventory_count` differs from its manifest
length. Every frame field is always sent: empty lists as `[]`, absent values
as `null`, and a frame missing a field is refused. orca replies
`Welcome` with the host capability list, or refuses with a typed
`IncompatibleProtocol` when the protocol versions differ. The plugin refuses a
`Welcome` with a different protocol version, or one missing any capability in
`REQUIRED_CAPABILITIES`. There is no cross-version compatibility, independent
of the daemon's build or libc.

### Roles and the caller

Each manifest entry carries the tool's `id` (its committed UUIDv7), `role`
(`any`/`read`/`admin`/`super-admin`), `core_planned`, `risk`,
`dry_run_aware`, `data_mutation`, `local_only`, `reaches`, `tool_calls`,
`tool_callable` and `remote_admin`, as `#[orca::tool]` declared them; all are
required. The daemon installs these into `dispatch::tool_roles` at load, so
REST, MCP and `mesh/exec` gate plugin tools exactly like core ones. A `Hello`
whose tool names any other role fails to decode. The daemon refuses a role-`any`
tool that is not `core_planned` when it declares a data mutation or its
verb is not read-shaped.

Api-surface ops declare `policy.role` as `read`, `admin` or `super-admin`; a
surface naming any other role, including `any`, is refused with the op named.
Tools the daemon derives from surface ops carry no manifest id.

Unit-surface ops (`<kind>.<action>` from a plugin's unit provider) declare no
role. They follow the `#[orca::tool]` default: `list`/`detail` are `any`, and
every create, update, upsert and delete is an `admin` data mutation. Update,
upsert and delete args carry the same verified `caller`.

`Invoke` carries a `caller` (`user_id`, `username`, `role`, `can_mutate`): the
identity the daemon verified for that request (REST session or token user, MCP
authenticated user, or the user re-resolved locally from a mesh caller token).
It is never the daemon's own operator identity, and is `null` when the request
had none. The toolkit's serve loop exposes it as `ctx.caller()`.

## Host capability surface

The reverse-direction `cap` messages. The set the loader serves is the
`CAPABILITIES` const in
[`projects/plugin-loader/src/capability.rs`](../projects/plugin-loader/src/capability.rs)
(`db.op`, `secret.op`, `http.request`, `http.stream`, `agents.register`):

| cap | args → result | serves |
|-----|---------------|--------|
| `http.request` | buffered `{method,url,headers,body}` → `{status,headers,body}` | HTTP+TLS from the daemon's single reqwest/rustls stack |
| `http.stream` | streaming response body, delivered as cap stream-frames (`ByteStream`/`EventStream`) | streamed bodies without buffering host-side |
| `db.op` | typed CRUD (the `DbOp` `List`/`Get`/`Upsert`/`Delete` surface; core tables via the empty-namespace convention) | the plugin's namespaced tables and the fixed core tables |
| `secret.op` | secret backend op | reads/writes against the secret backend |
| `agents.register` | contribute an `AgentRegistration` into the core agents domain | domain registration over the cap channel |

The plugin HTTP surface is `plugin_toolkit::client`, exposing the orca-owned
`Request`/`Response`/`Stream` types as the boundary (*re-export is not
abstraction* — a plugin never names reqwest or `futures_util`). Transport and
log caps are tracked as future additions.

### TLS verification policy

A plugin's `insecure` flag on `http.request`, `http.stream`, and `ws.open` is a
request, not a decision. Core grants it only when an enabled endpoint owned by
that plugin is admin-marked `insecure` and one of its enabled routes matches the
target URL's host, port (a portless route means its scheme's default port), and
TLS family (`https`/`wss` or `http`/`ws`); otherwise the call is refused.
Insecure HTTP requests never follow redirects, and open insecure WebSocket
sessions are closed on the next `ws.send`/`ws.recv` once the endpoint is
unmarked or disabled.

Marking an `fqdn` route insecure trusts DNS for that name: whoever controls its
resolution receives unverified TLS traffic. Prefer IP-literal routes for
insecure endpoints.

`db.op` is the same seam established for DB ([[plugin-db-through-core-design]]),
generalized to every heavy capability and carried on the socket.

### Capability payload contracts

- `http.request` returns the response for any status. Core does not treat
  4xx/5xx as an error; the plugin's client applies its own status semantics.
- `http.stream` never buffers the body host-side. The first chunk (`seq == 0`)
  is always `HttpStreamChunk::Head` with the status and headers; body slices
  follow in wire order (`seq >= 1`), then a `CapStreamEnd`.
- `db.op` addresses a table inside the plugin's own `namespace`. Core resolves
  it to `plug__<namespace>__<table>` and refuses any other table. `DbValue` maps
  1:1 to `rusqlite::types::Value`: `Bool` binds and reads as `INTEGER 0/1`,
  `Blob` JSON-encodes as a byte array. `ColumnDef::sql_type` is a SQLite storage
  class (`TEXT`, `INTEGER`, `REAL`, `BLOB`, `NUMERIC`).
- `secret.op` addresses a secret by name (`get`, `set`, `exists`, `delete`), or a
  secret of the plugin's own instance by instance id and key (`instance_get`).
  `instance_get` replies `found: false` for a key the instance does not have. A
  refused read fails with the error kind `secret_denied` and an unreadable source
  with `secret_source_unreadable`. An orca without `instance_get` answers
  ``bad op payload: unknown variant `instance_get` ``, which the toolkit reports
  as `OrcaTooOld`.
- `agents.register` carries each registry vec as a pre-serialized JSON array
  string, so `plugin-abi` does not depend on the `agents` crate. Re-registering
  the same `name` replaces the provider in place.

## Plugin runtime harness (`plugin-toolkit`)

Authoring is declarative. A plugin declares its tools with `#[orca::tool]` and
its backends with the backend declarations, and ships as an `rlib` + a `[[bin]]`
whose `fn main()` is a short call to the typed `Plugin` builder
(`projects/plugin-toolkit/src/plugin.rs`):

```rust
plugin_toolkit::instrument::bootstrap!();
use plugin_toolkit::plugin::Plugin;
use jellyfin as _; // force-link so #[orca::tool] registrations aren't dead-stripped

fn main() -> plugin_toolkit::anyhow::Result<()> {
    Plugin::named("jellyfin", plugin_toolkit::plugin_version!())
        .tools(["jellyfin."])
        .serve()
    // service/storage/replication backends add .service(..)/.storage(..)/.replication(..) facets.
}
```

The builder facets and the required force-link `use <crate> as _;` are documented
in [`plugin-authoring/native-plugin.md`](plugin-authoring/native-plugin.md).

`Plugin::serve` first clears inherited ambient capabilities, then runs the
toolkit's serve loop over the linked `#[orca::tool]` inventory. The loop owns: socket connect, handshake, decode `Invoke` frames, call the generated
dispatch fn, encode `Result`. The HTTP client seam (`plugin_toolkit::client`) and
the DB/secret accessors emit `cap` frames and await the reply, so the plugin
links **none** of reqwest/rustls/hyper. The plugin drives its tool futures on the
shared orca-owned reactor (`plugin_toolkit::reactor`).

## Privileged ops (`orca admin plugin-apply`)

A plugin runs as the unprivileged service user. For root work on its own host
it calls `plugin_toolkit::privileged::apply(plugin, op, payload)`, which runs
`sudo -n $ORCA_BIN admin plugin-apply` with `{plugin, op, payload}` on stdin.
`$ORCA_BIN` is the root-owned helper `/usr/local/libexec/orca/orca`, set by the
supervisor only when that helper is installed (`sudo orca identity privilege
repair` installs it). The call goes through orca's one privileged seam
(`utils::privileged`), so it gets the same guarantees as core: the program must
be an absolute, root-owned real file (no symlinks) whose parent directories no
group or other user can write, it is Linux-only, the caller waits at most 31
minutes (SIGTERM, then SIGKILL after 10 s), and it refuses when `ORCA_PRIVILEGED_REFUSE` is
set or inside a test harness. The toolkit's `lxc_exec`/`lxc_push` helpers and
the `pct`/`docker` restarts in `mount_recover` follow the same rules. In tests,
inject a fake with `utils::privileged::testing::with_exec` instead of running
sudo; a plugin's own test suite needs the latest toolkit for these guards. The
sudoers grant stays the real boundary. As root, orca:

1. resolves `plugin` only as a bare name in `<orca home>/plugins/` (the orca
   home of the user who ran sudo, from passwd);
2. checks the binary's sha256 against `.<plugin>.sha256`, which the installer
   writes beside it on every install, and stages the verified bytes into a
   root-only temp dir;
3. runs the staged copy as `<plugin> --privileged-op` with `{op, payload}` on
   stdin, a cleared environment, a fixed `PATH` and a 30-minute timeout;
4. relays its stdout and exit status, and audits plugin, op and caller uid
   (never the payload).

The plugin's `main` serves that mode with
`privileged::PrivilegedOps::new().op(name, handler)….serve_stdin()`: a closed
set of ops, each validating its own payload. The reply is one
`{ok, detail | error}` JSON line, and success needs exit 0 and `ok: true`.
Bootstrap grants the one sudoers line for this (the real binary path, no
wildcards). On Unraid, it also keeps the drop-in on the flash drive and
re-installs it at boot from a marked block in `/boot/config/go`.

## Loader supervisor

`plugin-loader` runs a **supervisor** over each plugin process:

- `install`: catalog/`--name` fetch keyed by arch (a delegating plugin needs no
  libc split, and a single portable build may suffice), written to the install
  dir.
- `load`: spawn the process, connect the socket, complete the handshake,
  register the manifest's tools + backends into the live registry.
- `health`: missed heartbeats / socket close → restart with backoff. A crash is
  isolated: the daemon logs it and respawns; **orca stays up when a plugin dies.**
- `unload`: send `shutdown`, SIGTERM after a grace period.

## The web UI is a plugin too

The web UI is an out-of-process plugin under this model: **peacock**
(repo [argyle-labs/peacock](https://github.com/argyle-labs/peacock)) registers
`contract::web`, owns the root route `/`, and renders via its `WebProvider` `render`
tool (or a Vite `dev_upstream` in dev); orca core proxies `/` to the peacock
process.

## Thinness is a requirement

Delegating capabilities keeps a plugin carrying **only** its own logic +
generated types + serde. Every slice enforces this as it lands:

- **Delegate, never bundle.** HTTP/TLS, DB, secrets, transport, and logging are
  host capabilities. A plugin that only does DB/secret/logic links no
  `reqwest`/`rustls`/`tokio-net` at all.
- **Minimal features by default.** Plugins build the toolkit with
  `default-features = false` and opt into only what they use; a plugin never
  pulls the `full` profile for capabilities it delegates.
- **Measured + budgeted in CI.** The release workflow reports every artifact's
  size and warns over a size budget (`PLUGIN_SIZE_BUDGET_MIB`), so bloat is
  visible per-build. The budget ratchets down as plugins shed bundled deps.
- **Tracked to completion.** The `reqwest`-shedding effort (progenitor clients
  still link `reqwest`) is an open, tracked step toward the thin profile.

## Thin by architecture: everything heavy lives in core

> Status: **Snapshot** — ongoing thinning work, phased and measured in CI.

Crash isolation, libc independence, and wire-protocol version stability hold the
moment a plugin becomes a subprocess. Size is a separate axis: a subprocess bin
that still statically links the whole `reqwest`/`rustls`/`hyper`/`tokio` stack is
as large as the code it links (proxmox measures ~37 MiB stripped on darwin).

Size falls when the heavy code **moves into core** and the plugin reaches
it through the orca runtime. The governing rule: a plugin links *almost nothing*
at runtime — everything expensive is a host capability or a build-time artifact.

**End-state plugin links ONLY:** `serde` + `serde_json`, `plugin-proto`
(serde-only), a thin `plugin-toolkit` serve harness + capability shims, its own
generated **types** (structs — not clients), and its logic. It does **not** link
`reqwest`/`rustls`/`hyper`, `tokio` (full), `schemars`/`clap`/`axum` at runtime,
progenitor's reqwest client, or `rusqlite`.

Today's bloat sources, and where each goes — phased, each step measured against
the CI size budget:

| Bloat in the plugin today | Moves to core as | Phase |
|---|---|---|
| `reqwest`/`rustls`/`hyper` (HTTP+TLS) — the bulk | `http.request` capability; `plugin_toolkit::http` becomes a cap-backed shim | **A** ✅ (#29) |
| progenitor client hardwired to `reqwest::Client` | `plugin_toolkit_build` retargets the generated client onto the cap-backed http client (or a reqwest-API-shaped shim) — typed clients keep working, link no reqwest | **B** (hard) ✅ (#30, #33) |
| `tokio` (full) + serve's tokio runtime | micro-executor (`futures::executor::block_on`) — all I/O is synchronous cap round-trips, so no reactor is needed; `tokio` → in-process-only feature | **C** ✅ (#45) |
| `schemars` (tool/arg schemas) | bake manifest/backends/schema JSON as **build-time** string consts; `schemars` → build-dependency, not a runtime link | **D** ⏸ (deferred) |
| `dispatch` pulling `axum`/`reqwest`; `clap` arg parsing | split dispatch so plugins link only a registry+invoke core; `clap` → in-process-only | **E** |
| `stream-client`: `tokio-tungstenite`/`native-tls` (dockge) | `transport.open`/`send`/`recv` capability | **F** |

Phase A (HTTP capability) is the highest-leverage — it removes the largest
single chunk and unblocks measuring the rest. Phase B (progenitor) is the
hardest: the generated client's `reqwest` coupling is why `reqwest` can't simply
be dropped from a feature list. Everything after B is incremental subtraction.

Phase D is **deferred**: the only runtime `schemars` entry on the thin path is
the tool-manifest `schema_for!` in `dispatch::erased`, and baking it at build
time is trivial for descriptor/codegen plugins (proxmox — schemas are already
spec-derived data in `plugin-toolkit-build`) but forks for hand-written
`#[orca::tool]` plugins, since a plugin's `build.rs` can't introspect its own
not-yet-compiled tool types. The two resolutions (build-side type replica vs.
committed manifest artifact + drift gate) should be chosen against a *real*
hand-written thin plugin's needs — and none exist in-tree yet (docker/dockge
are unported, peacock lives in its own repo, `agents` is in-process). Revisit D
when the first hand-written thin plugin is ported.

The thin profile excludes `tokio`. The domain crates' `dispatch_op` seams
(`plugin-toolkit`, `contract`, `dispatch`, `service`, `deploy-target`,
`storage`) drive their backend futures on `futures::executor::block_on` there.

## API surfaces (`orca.api-surface/v1`)

`endpoint.columns` names the endpoint-row columns an auth template may
substitute as `{endpoint.<col>}`. A column the secret scrubber treats as
sensitive (`scrub::is_sensitive_key`: `password`, `api_key`, `token`,
…) is refused at parse and at resolve — secrets come only from the vault via
`{secret}`. The one exemption is `token_id`, matched after the same
normalisation (`scrub::normalize_key`), so `tokenId` and `TOKEN-ID` are
exempt too.
