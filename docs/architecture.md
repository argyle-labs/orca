# Architecture

> Status: **Living doc.** The three-role binary, three-surface tool model, ports, identity, and state ownership.

Orca is a single Rust binary that runs on every system in the mesh and
exposes one tool surface (CLI / REST / MCP) via the
`#[orca::tool]` macro. Every host runs the same daemon; lifecycle,
storage, services, and observability are all orca verbs.

For sequencing of what's shipped vs. next, see
[`planned/`](planned/README.md).

## The three-surface model

A single `#[orca::tool]` declaration in a domain crate (e.g.
`projects/system`, `projects/containers`) emits to all three
surfaces automatically:

| Surface | Entry point |
|---|---|
| CLI | clap subcommand under `orca <noun> <verb>` |
| REST | `/api/v1/<tool>` on `:12000` (HTTP) and `:12443` (HTTPS) |
| MCP | JSON-RPC 2.0 over stdio for Claude Code / agentic clients |

The web UI is a separate surface: the out-of-process `peacock` plugin
consumes the REST surface and owns route `/`.

The `#[orca::tool]` macro is the sole emitter of `#[utoipa::path]`
entries, so every endpoint lands in the OpenAPI spec automatically.
Transport-specific domain logic lives in the domain crates;
`projects/server` stays thin.

## Workspace layout

```
projects/
  acquisition/     generic acquisition domain (search/grab drivers, blocklist, matching)
  agents/          core agents domain: agent/hook/skill/command/fragment registry (the base roster is registered by the external argyle-labs/agents plugin)
  auth/            credentials, sessions/tokens, PKI (CA + cert mint/rotate)
  backup/          backup runs, stores, restore and retention tools (orca-backup)
  build-env/       the one place build scripts read environment: the build kind (dev or release) and the dev build's commit sha (orca-build-env, no dependencies)
  config-source/   config rows and their sources
  container-runtime/  container runtime SDK seam
  containers/      runtime-agnostic container model + adapter trait
  contract/        stable contract types + metadata traits (cache-friendly leaf)
  conversation/    agent session state + background agent jobs
  db/              encrypted SQLite: config rows, migrations, registries, manifest parser
  deploy-target/   generic deploy-target domain (one model, one adapter trait, one registry)
  derive/          stable proc-macros (orca::object/orca::object(error)/orca::seam, aliases)
  orca-macros/ #[orca::object(table(...))] + #[orca::object(replicate(...))] proc-macros
  orca-macros/  expansion helpers shared by the derive crates
  orca-macros/     #[orca::tool] + #[orca::tool(endpoint = make_client)] proc-macros
  dev/             developer-only tooling (cargo-watch supervisor, dist helpers)
  dispatch/        tool dispatcher (routing + manifest emit); exports DISPATCHER
  eslint-config/   shared ESLint config for TypeScript surfaces
  files/           generic fs primitives (list/read/search/tree/stat) + vault
  graphql/         generic stateless GraphQL client
  hosts/           host status: which hosts exist and whether they are up
  identities/      principals: users, groups, hosts, systems
  inventory-tests/ test-only crate linking every domain (inventory population)
  lint-ratchet/    clippy warning ratchet against .config/lint-baseline.json
  orca/   registration types/paths the derive macros expand into
  mcp/             MCP serving core: the long-lived McpPool JSON-RPC client
  media/           generic media domain: media types, units, served_by/downloaded_by
  mesh/            mesh: mTLS, mDNS discovery, pairing, peer exec, cert rotation, power and wake (orca-mesh)
  model/           LLM engine + backends (Claude / LMStudio / Ollama) + glob search — core
  net/             HTTP client (reqwest + rustls), TLS pinning, probe-error classification, route probe (orca-net)
  namespace/       resource grouping — shareable per-user workspaces
  notifications/   backend-agnostic event/notification dispatcher
  openapi/         OpenAPI parser + navigable view
  orca-inventory/  topology aggregator (mesh members + system nodes)
  pki/             X.509 CA + cert issuance, signed envelopes, mesh SAN compat, rustls crypto provider (orca-pki)
  plugin-abi/      plain-serde plugin capability contract (re-exported as plugin_toolkit::abi)
  plugin-proto/    out-of-process plugin wire protocol (Unix socket, JSON frames)
  plugin-loader/   spawns + supervises subprocess plugins; capability delegation
  plugin-toolkit/  the plugin authoring surface (no core crates)
  plugin-toolkit-build/  build.rs codegen for typed OpenAPI/GraphQL clients
  replicate/       mesh table replication: LWW export/merge (package orca-replicate, depends on utils only)
  route/           route model and route invocation
  runtime/         plugin host (package name `plugins`): registry + KV + install
  scrub/           secret scrubbing: the one keyword list and redactors (orca-scrub)
  secrets/         secret storage and references
  server/          thin HTTP+MCP transport layer (binary `orca`)
  service/         generic service domain (deployable services, location-agnostic)
  spec/            OpenAPI/GraphQL spec registry tools
  storage/         generic storage adapter trait + registry
  system/          system base: host identity, system id/info, release + self-update, periodic jobs, policy scope, capability, fleet types (orca-system)
  system-lifecycle/  install, daemon, scheduler, cron, packages, lxc exec, config tools, the system.* tools and the fleet update fan-out (orca-system-lifecycle)
  system-ops/      logs, notifications, telemetry, security, certs, dns/disk/config/capacity diagnostics (orca-system-ops)
  system-plugins/  plugin manager, fetch, discovery, apply, signature checks, release targets (orca-system-plugins)
  system-services/ service endpoints/instances/tools and the container reconciler (orca-system-services)
  system-storage/  quotas, mounts, shares, autofs, replication, source election, CI runner (orca-system-storage)
  thin-plugin-fixture/  minimal plugin used to test the plugin toolkit surface
  tool-registry/   what #[orca::tool] expands into: registrations, ErasedTool, CliOp, register_op!
  utils/           dependency-free primitives: ids, hashing, encoding, time, paths, atomic writes, Route types, procs, privileged exec, daemon state
  verb-shape/      canonical verb names and shapes
  wire/            JSON schema/validate/wire coercion, JSON-RPC, framing, YAML (orca-wire)
  wol/             Wake-on-LAN magic packets
  workspace-hack/  cargo-hakari feature-unification crate
```

The SvelteKit web UI ships as an out-of-process plugin, **peacock** (repo
[argyle-labs/peacock](https://github.com/argyle-labs/peacock)), whose SvelteKit
project lives at `peacock/ui/`. peacock registers `contract::web` and owns the
root route `/`; orca core serves the UI by proxying unmatched `/` requests to
peacock's `peacock.render` tool in prod, or to peacock's Vite dev server (the
web provider's declared `dev_upstream`) in dev. The `ui.enabled` DB setting
gates the `/` owner at runtime. See [`OUT-OF-PROCESS-PLUGINS.md`](OUT-OF-PROCESS-PLUGINS.md).

The system domain is a base crate plus leaves, so an edit rebuilds one leaf
and `server` rather than the whole domain:

```
orca-system (base)
  ├─ orca-mesh ─────────────┐
  ├─ orca-system-plugins    │
  ├─ orca-system-storage ───┤
  ├─ orca-system-ops        │
  │                          ├─ orca-system-services ── orca-backup
  │                          └─ orca-inventory
  └─ orca-system-lifecycle (depends on every leaf above)
```

Leaves depend on the base and on lower leaves only. Where the base must reach
code that lives in a leaf, the leaf registers an `inventory` hook the base
iterates: `host::LocalSummaryWarmer` (mesh warms the `system.detail` summary
owned by lifecycle), `update::PostApplyHook` (lifecycle refreshes the
privileged copy after a self-update) and `policy_scope::MemberClassProbe`
(storage reports `ci-runner`, mesh reports `workstation`). The fleet fan-out
behind `system.update` lives in lifecycle and reaches mesh's
`fleet_targets`. `server` links every leaf with `use <leaf> as _;` so each
leaf's `#[orca::tool]` registrations reach the binary;
`inventory-tests/tests/server_tool_set.rs` pins the linked tool set.

The convergence drivers `container_reconcile.rs` (orca-system-services) and
`mount_converge.rs` (orca-system-storage) are the surface the initiatives
tracked in [`planned/`](planned/) extend.

**Self-heal / remediation.** `container_reconcile.rs` is a periodic per-host
driver that lists the local container inventory, compares it to desired state,
and acts under a `RemediationPolicy` — `Notify` (default: raise a dismissable
proposal, change nothing), `AutoFix` / `AutoFixNotify` (apply and optionally
notify), or `Disabled`. The policy is read/written via the
`system.remediation.get` / `system.remediation.set` tools. Under the default
`Notify` policy the pass is dry-run: it proposes, and the operator opts a host
into an acting policy to let it remediate.

Plugins come in two forms, both **out-of-process**. **Native subprocess
plugins** (e.g. the first-party `jellyfin` / `plex` repos) are an `rlib` crate
with a `[[bin]]` entrypoint — a `main.rs` whose `fn main()` is emitted by a
`serve_*_plugin!` macro — built as a small binary that `plugin-loader` spawns and
speaks to over a Unix socket (`plugin-proto`), depending only on
`plugin-toolkit`. Each plugin runs in its own process; orca reaches it over the
socket. A second path — `orca-plugin.toml` manifest plugins — registers external
MCP servers. See
[`plugin-authoring/`](plugin-authoring/README.md) and
[`plugin-loading.md`](plugin-loading.md).

The governing design rules: **thin plugin, maximal core** (every heavy
dependency lives in core and is reached over a capability or an orca-owned
surface); **a seam must have a sole-consumer justification**; **re-export is not
abstraction** (a plugin reaches HTTP, async, and runtime facilities through
orca-owned seams, which stay the boundary); and **agents are a core
domain** (the agents domain lives in core at `projects/agents`; its registration
machinery is exposed through `plugin_toolkit` — like `db`, `secret`, `storage`,
`service`, `containers` — so any plugin can contribute agents/hooks/skills/commands/
prompt-fragments into the core domain, with the base roster supplied by the external `argyle-labs/agents` plugin at runtime).

## Process capabilities

Every orca entrypoint (the `orca` daemon/CLI `main` and the plugin entry point
`plugin_toolkit::plugin::Plugin::serve`) calls
`utils::capabilities::clear_inherited_ambient()` first, before tokio or any
other thread starts. `Plugin::serve` is the only public way to serve a plugin
over orca's socket, so no plugin can skip the clear. Ambient capabilities are per-thread and inherited, so
clearing them once at startup means no thread and no spawned child inherits
one, whatever the parent was launched with. A helper that needs a capability
carries it as a file capability. Kernels before 4.3 have no ambient set; there
the call fails and is ignored, and there is nothing to clear.

## Ports

| Port | Bind | Purpose |
|---|---|---|
| 12000 | HTTP | REST + MCP-over-HTTP, browser UI |
| 12443 | HTTPS | Same as 12000 with TLS |
| 12002 | mTLS | Mesh (peer-to-peer dispatch + replication) |

All three are per-host configurable. Resolution precedence
(`projects/db/src/ports.rs`): env (`ORCA_HTTP_PORT` / `ORCA_HTTPS_PORT` /
`ORCA_MESH_PORT`), then the DB config store (`config_rows[noun="ports",
name="rest"]`, written by the `config.*` tools), then the compile-time
defaults. Always read via `http_port()` / `https_port()` / `mesh_port()`
— never the consts at runtime.

## Identity, trust, and pairing

Each host has a stable `peer_id` anchored to `/etc/machine-id` (or
a fixed path on systems where `$HOME` churns). Pairing = mutual mTLS trust;
no asserted-role fallbacks. Each member is `secure` (may hold other members' secrets) or insecure
(holds only its own plugins' secrets); promotion is relayed from a trusted member.

Cross-host dispatch is opt-out via `local_only` flag. A verb's system id argument
routes the call through the mesh to that system; verbs without one take the
interim selector (`--peer <system-id>` on CLI, `X-Orca-Peer` header on REST)
until they address systems by id themselves (orca#815).

Secrets never cross to non-secure hosts; sensitive operations
delegate back to a holder via callback.

## Config + state storage

Two tiers:

- `~/.orca/` — files (mesh-replicated where opt-in)
- `~/.orca/orca.db` — encrypted SQLite, key at `~/.orca/.db_key`

`orca.toml` is build/runtime app config; `orca.db` is dynamic
state (config rows, secrets, install state, scheduler runs).
Database stays small — logs/metrics/history land on disk with
retention, not as rows.

## Where state lives

Canonical map. State of a given kind has exactly one owner.

| State | Lives in | Owner |
|---|---|---|
| Desired state | config repo `main` branch | operator |
| Realized state | config repo `state/` branch | orca daemon |
| Runtime state (peers, tasks, scheduler runs, lifecycle events) | SQLite DB on each peer (`~/.orca/orca.db`) | orca daemon |
| Non-secret envs | DB (config store) | orca daemon |
| Secrets | secret backend (orca-native / 1Password / bw / vaultwarden) | backend |
| Mesh-replicated state (peer roster, trust info) | mesh CRDT | orca daemon (replicated) |
| Escrow state (DR keys, founding-peer CA) | secret backend, k-of-n distributed | gated subset of peers |

Boundaries:

- DB syncs to the config-repo `state/` branch on commit; reconciler
  only **reads** from the `main` branch, **writes** only to the DB
  and target hosts.
- Secrets never sit in the config repo — only handles do. Resolved
  values live in memory on a holder node at projection time and are
  zeroed after the write.
- The mesh CRDT is the only state replicated by gossip; everything
  else is per-peer-local or backend-owned.
- Escrow is the **only** state where a key is intentionally split
  across peers without a single owner — k-of-n unlock by design.

## See also

- [`single-binary.md`](single-binary.md) — why one binary, build sequence
- [`replication.md`](replication.md) — how replicated tables merge across the mesh
- [`repo-structure.md`](repo-structure.md) — directory-level map
- [`planned/`](planned/README.md) "Cross-cutting standing rules" — dev + deploy + hard rules
- [`install-runbook.md`](install-runbook.md) — fresh-host bootstrap
- [`plugin-authoring/`](plugin-authoring/README.md) — plugin contract
- [`planned/`](planned/README.md) — phasing

## Host identity and system invariants

- `machine_id` is set once by `host_identity::init()` and never re-derived in-process: certificates are minted with it as their CN and later compared against it, so a value that changed mid-process would break that comparison. Reading it before `init()` panics by design; `try_machine_id()` is the degrading variant. The display hostname, by contrast, self-heals from the OS on a cache miss.
- Restarting an OpenRC service that is in the `crashed` state requires `rc-service <name> zap` before `start`; a plain `start` reports "already started" and leaves it crashed. `system.service.restart` encodes this.
- Container detection checks container signals before DMI (inside a container DMI describes the host). An lxcfs mount over `/proc` marks an LXC guest even when cgroup v2 hides `/lxc/` and Alpine writes no `/run/systemd/container`; a Proxmox host mounts lxcfs at `/var/lib/lxcfs`, never over `/proc`.
- Container reconcile is gated by the host remediation policy: `auto_fix` acts silently, `auto_fix_notify` acts and raises a notification, and `notify` (the default) reconciles read-only and never restarts a container.
