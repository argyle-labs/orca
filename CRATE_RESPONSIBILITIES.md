# Crate Responsibilities

The single source of truth for what each crate owns. **Before adding code, find
the crate that already owns the domain.** Before adding a new crate, justify
here why none of the existing crates can absorb the responsibility.

The authoritative member list is `Cargo.toml [workspace.members]`. Every crate
lives under `projects/` with a flat package name (no `orca-` prefix).

> **Status: TARGET model.** This document describes the domain-oriented target
> the workspace is migrating toward (23 crates, down from ~36). The migration is
> staged bottom-up; the DB data-access seam (PR #436) is the first step and is
> merged. Where a crate below has not been carved/renamed yet, this doc is the
> north star for where its code belongs. See the roadmap at the end.

## Principles

1. **Domain-driven, not too many crates.** Each crate is a coherent capability with a clear delineation of responsibility — not a per-feature dumping ground.
2. **Each domain owns its storage.** A domain owns its own tables and CRUD. `database` holds only primitives (pool, schema bootstrap, migrations, replication). There are **no `*-store` helper crates** — storage is not a separate layer, it's part of the domain that owns the concept.
3. **One owner per responsibility.** If two crates implement the same primitive (hashing, http client, path resolution), one is wrong.
4. **Dependencies point down** along a single acyclic spine (below). No upward edges, no sibling cycles.
5. **Seams are the norm.** Nearly every domain exposes a plugin provider/consumer seam so a plugin can register providers or contribute data. Only the foundation, `authentication`, `systems`, `plugins`, and `server` are internal.
6. **Names plural where natural.** `hosts`, `systems`, `configs`, `deployments`, `models`, `identities` — the crate manages many of the thing.
7. **Frequently changed code lives where only its users rebuild.** Editing a file rebuilds every crate that depends on its crate, and Cargo features do not change that. So:
   - a crate with more than 15 dependents holds types, traits and registration only;
   - a crate low in the graph never calls a crate above it; it defines a trait or a fn-pointer table the higher crate implements;
   - proc-macros emit thin glue that calls generic functions in a runtime crate;
   - a crate never re-exports a module that changes often;
   - frequently changed code gets its own crate.

---

## Dependency spine (low → high)

```
database, utils
  → contracts
    → sdk
      → identities
        → { authentication, authorization }
          → hosts
            → systems
              → capabilities (deployments · models · agents · files ·
                               specs · notifications · mcp · media ·
                               secrets · storage · configs)
                → server
                  → topology
```

A crate **MAY** depend on anything strictly below it on the spine. It **MUST
NOT** depend on anything at or above. `topology` sits at the very top: it is the
one crate allowed to depend on every domain, because nothing depends on it.

---

## Foundation (6) — pure, everything depends on them

### `utils`
Pure, stateless primitives with no workspace dependency. **No tools, no
tables.** Ids, hashing, encoding, url, slug, home, version math, build info,
time, shell quoting, paths, atomic writes, touch, secrets wrapper, daemon
state, shutdown, the reactor and invocation scope, privileged exec, the OS
process table (`procs`), and the shared `Route`/`Routes` types. Features:
`reactor` (tokio: `reactor`, `privileged`, `time::poll_until`,
`state::wait_for_mode`, the async invocation scope), `rt` (adds tokio-util:
`shutdown`), and `test-scope`.

### `tls`, `scrub`, `wire`, `pki`, `net`
Leaf crates below the domains:
- `tls` (rustls only) — the orca crypto provider and the client/server config
  builders.
- `scrub` (`utils`) — the one secret keyword list and the text/JSON redactors.
- `wire` (`utils`) — `json_schema`, `json_validate`, `json_wire`, `jsonrpc`;
  `framing` (tokio) and `yaml` (serde_yaml) behind features of the same name.
- `pki` (`utils`, `derive`, `tls`) — CA and cert issuance, signed envelopes,
  and `mesh_compat`.
- `net` (`utils`, `scrub`, `tls`) — the `http` client, `tls_pin`,
  `probe_error`, and `route_probe`.

Domain modules live with their owner: `contract::refusal`,
`deploy_target::publish` (`RoutesPublish` extends `Routes`),
`storage::{capacity_trend, mount_audit}`, `files::config_format`,
`system::{config_parse_log, schedule, mesh_status, user}`, `model::search`,
`db::reachability`.

### `database`  *(rename ⟵ `db`)*
Storage machinery **only**: the connection pool / data-access seam
(`Db` read/write/tx + async wrappers over one keyed-connection pool),
schema bootstrap, migrations, and the replication engine. **Owns no domain
tables.** Domains build their CRUD on this; they do not open their own
connections.

`db-shared` is the database machinery for the shared authoritative store
(orca#1675): the `Store` trait over SQLite, Postgres and MySQL, one migration
source rendered per dialect, a per-member pool with acquire/statement timeouts
and a circuit breaker, and per-member role provisioning. It is a separate crate
so the Postgres and MySQL drivers rebuild only its users, not every `db`
dependent. It owns no domain tables beyond its own ledger and `member_roles`.

> **Never WAL.** SQLCipher runs `journal_mode=DELETE`, `synchronous=FULL`,
> `busy_timeout=5000`. WAL + multiple connections yields short reads on `-shm`
> (error 522), and the unraid state dir is FUSE (shfs). `open`/`open_default`
> check out a connection from one process-wide pool keyed by database path, so
> each connection pays the SQLCipher KDF once. The pool holds at most 32
> connections; when every slot is busy the caller gets an unpooled connection.
> A returned connection is rolled back and reset to `foreign_keys=ON`; it is
> dropped instead if it holds attached databases or temp tables, and a slot is
> dropped once its file is gone. A pooled connection is never held across
> `.await`; async callers go through the `Db` seam via `spawn_blocking`.
> `db::snapshot` backs up and restores the live database with the SQLite backup
> API (bounded retry on a locked database) and restores its `.db_key` with it.

### `contracts`  *(rename ⟵ `contract`)*
Cold shared types + service-trait **seams**, no tokio/axum/inventory. `ToolCtx`,
`OrcaTool`/`OrcaToolDef`, `CallerIdentity`, `OrcaError`, the generic `Status`
type, and the generic **namespacing seam** any crate uses to group its resources
(`home`/`work`/`personal`). The stable leaf the macros and dispatch anchor to.

### `sdk`
The **universal tool-authoring + dev** crate. Every tool-defining crate (core or
plugin) depends on it. Absorbs: the `#[orca_tool]` proc-macros + registration
runtime (⟵ `derive` + `macro-runtime`), the toolkit facade, plugin wire types
(⟵ `plugin-abi` + `plugin-proto`), codegen (⟵ `plugin-toolkit-build`), and the **dev-overlay** (⟵ `dev`, see
Cross-cutting).

Current crates on this path, split so that editing the tool macro or the
dispatcher rebuilds only the crates that use them:

- `derive` — the stable macros: `snake_aliases`/`camel_aliases`,
  `orca_struct` (every data type), `orca_error`, `orca_async`. It sits below
  `utils`, so every crate can depend on it.
- `derive-tool` — `#[orca_tool]` and `#[endpoint_tool]`.
- `derive-resource` — `#[endpoint_resource]` and `#[derive(Replicated)]`.
- `derive-support` — the expansion helpers the three macro crates share.
- `tool-registry` — what `#[orca_tool]` expands into: `ToolRegistration`,
  `OpenApiToolRegistration`, `ErasedTool`/`ToolWrapper`, the `CliOp` inventory,
  `register_op!` with its typed CLI helpers, and the `ToolDispatcher` fn-pointer
  table through which `register_op!` CLI ops and the plugin serve loop reach a
  dispatcher, plus `INVENTORY_DISPATCHER`, the one plugins run on.
- `dispatch` — the dispatcher itself (routing, surfaces, REST/CLI/OpenAPI
  assembly). It exports `dispatch::DISPATCHER` for the daemon and CLI; only
  they and the crates that call it directly depend on it. `macro-runtime` and
  `plugin-toolkit` re-export `tool-registry`, never `dispatch`.
- A plugin binary's entry point is `plugin_toolkit::plugin::Plugin::serve`. It
  clears inherited ambient capabilities, then runs the `Plugin` builder on
  `tool_registry::INVENTORY_DISPATCHER`, which runs the plugin's own registered
  tools, so no plugin links `dispatch`. A plugin depends on `plugin-toolkit`
  (and `plugin-toolkit-build` for codegen) only, never a core crate; the
  architecture lint's seam rule enforces this.

---

## Identity & access — the IAM triad + secrets

### `identities`  🔌 seam
**Who exists.** Every principal — users, **groups**, hosts, systems/peers,
plugins — plus membership and the PKI cert-identity binding. Lowest domain.
**Seam:** orca as a central identity provider (SSO); plugins can **expose**
external identity sources (LDAP/OIDC, a service's own user/group model) into
orca **and** have them controllable *through* the plugin (create/update/disable
in the external source).

### `authentication`  *(⟵ `auth`, authn half)*
**Proving** an identity: credentials/login, sessions, tokens, OAuth, PKI/mTLS
handshake. Internal — proving is orca's own trust boundary; the pluggable part
(external directories, SSO tie-ins) lives in `identities`/`authorization`.

### `authorization`  🔌 seam  *(⟵ `auth`, authz half + `dispatch` role table)*
**What an identity may do:** roles/RBAC (the role table), permissions, access
grants (user/group → service/resource). **Seam:** service access + SSO tie-ins.

### `secrets`  🔌 seam
Identity-scoped, **multi-backend** secret storage. Personal creds
(Sonarr/Radarr/…) belong to a user's identity; also system/service secrets.
**Seam:** pluggable backend per secret/identity — 1Password, native keychain,
Bitwarden/Vaultwarden, config-DB fallback (all live). Consumers
(mcp/deployments/plugins/authentication) **fetch by (identity, service)** and
never store creds themselves.

---

## Machine & infrastructure

### `hosts`  🔌 seam
The reachable / capable / healthy view of **any addressable endpoint** — not
just a machine: a machine, a service (docker/vm/lxc), or an exposed API
(OPNsense/AdGuard/Caddy/Proxmox). Addressing, capabilities, status, keyed by an
identity. The status *type* is generic (`contracts`); `hosts` owns the status
*data*. **This is the node.** **Seam:** a plugin contributes
addressing/capability/status for the endpoints it fronts.

### `systems`  *(absorbs the mesh; hardware ⟵ `system_info`)*
A managed orca node: the hardware snapshot, local lifecycle (install / update /
daemon / remediation / diagnostics), **and the mesh** — peers are just other
systems: discovery, pairing, trust, mTLS, cert-rotation, exec, and roster +
status replication (the dissolved mesh crate). Internal. **`systems` must stand
alone** — peer-consuming logic lives
here rather than depended on downward. Home of the deferred anti-entropy /
gossip backstop idea (see Messaging).

orca crates read the running version at runtime via `utils::build_info::version()`;
there is no other version source. Any binary that links them must call `utils::build_info::set_version(env!("ORCA_VERSION"))`
first in `main`; otherwise it reports `0.0.0-dev`.

Build scripts read environment only through `orca-build-env`, a crate with no
dependencies that owns the one sanctioned build-time `std::env::var` read and the
release-version normalization that `plugin-toolkit`'s build script shares.

### `configs`  🔌 seam  *(⟵ `config_store` + `config-source`)*
Declarative configuration: a per-noun **schema registry** + **reconcile**
(status / diff / apply / pull / push / sync) over **multiple config sources the
user chooses** — DB-backed config rows, on-system config files, and git. *Git is
one path, not the store.* **Seam:** plugins register their own config
nouns/schema and can supply their own config source.
Fleet-wide documents under `config/_fleet/` register a typed validator
(`config_source::fleet_docs::FleetDocument`) so `diff` checks them too.

### `rollout`
Automatic deployment of orca and plugin releases to the fleet: the typed update
policy from meerkat (`config/_fleet/rollout.toml`), the release watcher, the
recorded roll plan, and the executor that drives `system.update` /
`plugin.update` ring by ring. Its own crate because it changes often and sits
above `system-lifecycle`, whose fleet roll it reuses; only `server` depends on
it. See [docs/rollout.md](docs/rollout.md).

### `storage`  🔌 seam
Storage adapter trait + registry. **Seam:** storage backends — NFS / SMB / S3
(already running locally) / … Keep storage logic orca-side; plugin backends stay
thin (fstype grammar + mount commands).

---

## Capabilities

### `deployments`  🔌 seam  *(⟵ `service` + `deploy-target` + `containers`)*
**What runs and where.** The deployable-service model + adapter, the
deploy-target registry, and **both substrates**: containers (Docker/LXC/Podman)
and VMs (Proxmox VMs/LXC, including VM↔container transfer). **Seam:** substrate /
deploy-target adapters (docker, proxmox, … register as providers). A deployment
*produces* a `hosts` entry; `deployments` owns lifecycle, `hosts` owns "is it
reachable/healthy."

### `container-runtime`  🔌 seam SDK
The plugin-facing contract for a container runtime backend: the container model,
`RuntimeAdapter` / `WedgeRecoverer`, wire args and `dispatch_op`. Plugins reach
it as `plugin_toolkit::containers`. The reconciler, registry and host-side proxy
stay in core `containers`. Dependencies: contract, derive and serde only, with no
db, notifications or TLS.

### `models`  🔌 seam  *(rename ⟵ `model`)*
LLM engine + backend abstraction (Claude / LMStudio / Ollama) + registry.
**Seam:** engine/backend providers.

### `agents`  🔌 seam  *(⟵ `agents` + `conversation`)*
Agent tool registry + composition, interactive session / REPL state, and
background agent-job management. **Seam:** agent tool providers.

### `files`  🔌 seam
Thin fs tool surface: `fs.{list,read,tree,search,stat}` + the embedded vault.
Owns `config_format`, the managed-config parse check. **Seam:** file / vault
providers.

### `specs`  🔌 seam  *(⟵ `spec`, slimmed)*
The spec **registry**: OpenAPI/GraphQL specs as first-class managed objects +
`spec.*` tools. Parses and calls specs through the `openapi` and `graphql`
crates. **Seam:**
spec providers.

### `notifications`  🔌 seam
Backend-agnostic event dispatch → backends. **Seam:** plugins emit their own
notifications/events through it **and** register delivery backends.

### `mcp`  🔌 seam
orca as an MCP **client**: the `McpPool` connecting to and calling **external**
MCP servers; fetches needed credentials from `secrets`. **Seam:**
plugin-registered MCP servers. Distinct from orca *serving* its own
`#[orca_tool]`s over MCP (that is `sdk`/dispatch/`server`).

### `media`  🔌 seam
Generic media capability domain: media **types** (audiobook / ebook / comic /
movie / music / …) × **roles** {`downloaded_by`, `served_by`}, **plus
`located_at`** — the physical file location (path / mount / host), resolved
through `storage`. **Location is 1..N copies:** one location is the common, valid
case; with storage replication (Syncthing, NFS/SMB/PBS/S3) the same item
reasonably lives in ≥2 places; a *missing* replica is an anomaly **only where
replication is expected** for that item. `served_by`/`downloaded_by` is **one
relation at two levels**: the media *type* (what CAN acquire/serve it) and the
managed *unit* (what actually got/holds THIS item — not derivable from the type).
Tools: `media.{list, detail, located-at}` for the type level, `media.unit.{list,
detail, rescan, want, skip, import, blocklist}` for the unit level, plus
generic fan-out verbs `media.library.{scan, status, dedupe}`,
`media.collection.{list, set}`, `media.metadata.{get, set}`,
`media.wanted.{list, search}`, `media.series.{audit, renumber}` and
`media.parity.audit` — each targets `--backend` or fans out over every backend of
the media type advertising the matching `MediaCapability`. A plugin exposes all of
these by implementing `MediaBackend` methods; no bespoke tool. **Seams:** downloaders/indexers register as
`downloaded_by`; servers/libraries as `served_by`. Not a single "media plugin" —
the domain is generic, plugins fill roles.

---

## Plugin host (1)

### `plugins`  *(⟵ `plugin-loader` + `runtime`)*
Spawn / supervise subprocess plugins: handshake, register their
tools/backends/schema, route invokes, serve host capabilities, plus the plugin
registry / install / KV store. The authoring side lives in the universal `sdk`.
Internal — this is the *host* that runs seams, not a seam.

---

## Surface (2)

### `server`
The `orca` binary: HTTP / MCP / CLI entry, `ToolCtx` wiring, the daemon
supervisor, and the dev proxy. **No business logic.**

### `topology`  🔌 seam  *(⟵ `orca-inventory` + `inventory-tests`)*
The composed cross-domain view: the **graph** over hosts / systems / deployments
/ storage / media — nodes come from `hosts`, edges from the higher domains —
plus the cross-crate integration tests that link every domain. **Seam:** a plugin
exposes info to inform its place in the topology. At the top of the spine so it
may depend on everything.

---

## Cross-cutting

### Plugin seams — the norm, not the exception
14 seam domains: `identities`, `authorization`, `secrets`, `hosts`, `storage`,
`configs`, `topology`, `deployments`, `models`, `agents`, `files`, `specs`,
`notifications`, `mcp`, `media`. Internal (no seam): the foundation
(`utils`/`database`/`contracts`/`sdk`), `authentication`, `systems`, `plugins`,
`server`.

### Dev-overlay (in `sdk`)  *(⟵ `dev`)*
`orca dev` runs a dev build that **supersedes the installed process only while
running** and reverts cleanly on stop/crash. **Additive & reversible** — never
uninstalls or kills the installed daemon; the installed process resumes if dev
exits, so the host is never left bare. Covers the core daemon **and** any plugin
(`plugins` prefers a dev build while active). Runs **bare-metal or in a Docker
container (preferred)**. Drives `deployments` (container), `server` (dev proxy),
`systems` (daemon lifecycle), `plugins` (dev-build preference).

### `lint-ratchet`  *(tooling)*
Runs clippy over any cargo workspace, with default features and with
`--all-features`, and compares the warnings with a committed baseline
(`.config/lint-baseline.json` here). The baseline records, per crate and lint,
each violation's fingerprint (file plus a hash of the normalized span text) and
how often it occurs. `check` fails when a count rises, when a fingerprint is new
even though the count is unchanged, and when a count falls until the baseline is
lowered. With `--since <ref>` it selects the crates changed since `<ref>` plus
their dependents, selects the whole workspace when a workspace-wide file changes
(root manifests, `.cargo/`, `.config/`, the baseline, migrations, or a file a
crate includes from outside its directory), and fails if the baseline allows
more than it did at `<ref>`. `update` rewrites the baseline but refuses to raise
any count unless given `--allow-raise`, and prints every rise either way.
Workspace-level lints that name a package count against that package, so counts
do not depend on which crates are selected. The run fails closed: a non-zero
clippy exit, a failed build script, any `error*` diagnostic (including an ICE),
a member without `[lints] workspace = true`, or rustflags that allow lints.
Takes the workspace root and baseline path as arguments so plugin repos run the
same checker. Depends only on serde/serde_json/thiserror.

### Messaging / broker — decision: no broker domain
Reconcile stays the **level-triggered source of truth** (self-healing; converges
after missed events/partitions). A broker is edge-triggered and does not replace
reconcile; a *central* broker is a rejected single point of failure (it would
regress the "orca must never bring down the host it manages" rule). Brokerless
**gossip / anti-entropy** is the right pattern *if* mesh replication ever strains
at scale, and is deferred into `systems`; the cheap 90% is ensuring mesh status
replication has a periodic full-state anti-entropy backstop. A `messaging` seam
remains a **candidate**, scoped to *external ingest only* (MQTT / Home Assistant
→ orca reacts). Running a broker as a service is already covered by
`deployments` + `hosts` + `configs` + `secrets`.

---

## Totals

**4 foundation + 16 domains + 1 plugin-host + 2 surface = 23 crates** (from ~36).

Domains (16): identities, authentication, authorization, secrets, hosts,
systems, configs, storage, deployments, models, agents, files, specs,
notifications, mcp, media.

### Dissolutions / merges / renames
- **Dissolved:** the mesh crate → `systems` (a peer is another system); `namespace` →
  generic seam in `contracts` (sharing → `authorization`, membership per-crate);
  `dispatch`'s role table → `identities`; `macros`
  (`derive` + `macro-runtime`) → `sdk`; `dev` → `sdk`.
- **Merges:** `service` + `deploy-target` + `containers` → `deployments`;
  `agents` + `conversation` → `agents`; `config_store` + `config-source` →
  `configs`; `plugin-abi` + `plugin-proto` + `plugin-toolkit` +
  `plugin-toolkit-build` → `sdk`; `plugin-loader` + `runtime` → `plugins`;
  `orca-inventory` + `inventory-tests` → `topology`. **Spec split:** OpenAPI/
  GraphQL parsers/clients stay in `openapi`/`graphql`; the `spec` registry +
  tools → `specs`.
- **Renames:** `db` → `database`; `contract` → `contracts`; `inventory` →
  `topology`; `model` → `models`.
- **Data moves:** `SystemInfoReport` mesh fields
  (`mesh_peer_count`/`mesh_paired_count`/`secure`) are write-only → delete;
  the `system_info` hardware snapshot → `systems`.

---

## Migration roadmap (bottom-up; each PR compiles green)

1. **Db data-access seam + reader-pool concurrency fix** — ✅ merged, PR #436.
2. **Foundation renames/folds** — `db`→`database`, `contract`→`contracts`;
   `macros`/`dev` → `sdk`.
3. **IAM triad** — split `auth` → `identities` / `authentication` /
   `authorization`; re-home `claim_identity` to `identities`.
4. **hosts + systems** — carve `hosts`; ✅ the mesh crate folded into the systems domain
   (2026-09-27: crate deleted, modules live at `system/src/mesh/`); move the
   `system_info` hardware snapshot in; delete the write-only mesh-count fields.
5. **configs** — merge `config_store` + `config-source`; route call sites onto
   the seam.
6. **Capability merges** — `deployments`, `agents`, `media` (add `located_at`),
   `specs` slim, `model`→`models`.
7. **plugins & surface** — `plugin-loader` + `runtime` → `plugins`;
   `orca-inventory` + `inventory-tests` → `topology`.
8. **Dev-overlay** — the bare-metal / container dev server in `sdk`.
