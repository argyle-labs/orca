# API cutover gaps: core slice

Everything this slice removed, so it can be added back. Recover any source with
`git show f16fb2ebb:<file>`. Exact arg and output schemas for every tool that
had a REST path are in [legacy-openapi.json](../legacy-openapi.json) (root
`openapi.json` at f16fb2ebb), under `paths["/api/v1/<tool>"]`.

Status values: `replaced-by <resource.verb>`, `gap -> <what should absorb it>`,
or `BLOCKER` (kept, because deleting it breaks startup, auth, mesh join or
self-update).

# Surfaces

## Plugin tools on MCP, CLI and REST

- source: `projects/dispatch/src/registry.rs` (`mcp_definitions`, `peer_tool_defs`, `http_dispatch`), `projects/dispatch/src/cli.rs:503-704` (`PluginVerbOp`, `fetch_plugin_verb_ops`, `is_dynamic_domain`, `plugin_verb_cli_commands_from`, `dispatch_plugin_verb`), `projects/server/src/main.rs:446-470,851-958` (`names_registered_op`, `command_tree`, `dispatch_op`), `projects/server/src/mcp/mod.rs:462-516` (`load_plugin_tool_rows` in `core_tool_catalog`), `projects/server/src/mcp/mod.rs:362-363` (`dispatchable` fallback in `tools_call`)
- did: listed every loaded plugin tool (local and peer) in MCP `tools/list` and `/api/mcp/catalog`, built `orca <plugin-domain> <verb>` CLI commands from the daemon catalog, routed `POST /api/v1/<plugin.tool>` and MCP `tools/call` to `dispatch::dynamic_dispatch`.
- now: plugin tools are absent from MCP, CLI, REST and OpenAPI. `/api/v1/{name}` and MCP `tools/call` answer not found for them. Internal dispatch (`dispatch::dispatch`, mesh relay, `tool.call`) still reaches them.
- callers: peacock/clients calling plugin tools by name; `views/src/quick.rs` reads `dispatch::dynamic_tool_names` (other slice); mesh listener tests (other slice).
- status: gap -> plugin data and actions reach clients through core resources and seam ops.

## `/api/v1/{name}` (tool REST)

- source: `projects/dispatch/src/registry.rs:813`
- did: `POST /api/v1/<tool>` for every core and plugin tool, documented in OpenAPI.
- now: serves core tools only and is left out of OpenAPI (`RouteMount::Tools` is undocumented).
- callers: `projects/server/src/daemon_client.rs` (`post_tool`, every CLI call to the daemon including `system.update` and `system.join`), `projects/server/src/mcp/mod.rs` (`call_core_tool_via_daemon`, MCP stdio bridge).
- status: deleted; the CLI and MCP stdio bridge call `/v1` (see [cli.md](cli.md)). Self-update and mesh join are `systems` actions.

## `/api/subscribe/fleet-update`

- source: `projects/server/src/serve/mod.rs:1780`; test `projects/server/tests/integration/subscribe_fleet_update_ws.rs`
- role: admin. WebSocket.
- did: streamed `mesh::subscribe::FleetUpdateFrame` text frames (per-host progress of a fleet roll) from the `subscribe_fleet_update` broadcast; on lag sent a `Gap { dropped }` frame.
- callers: peacock fleet update screen; no Rust callers.
- status: gap -> `rollouts` resource watch (`?watch=true`).

## `/api/subscribe/systems`

- source: `projects/server/src/serve/mod.rs:1825`
- role: session. WebSocket.
- did: every 2 s read `mesh::systems_roster(ctx)` as the caller and pushed a `SystemsFrame::Roster` (or `failed`) frame when it changed.
- callers: peacock systems list; no Rust callers. Also removed the latency-probe skip for `/api/subscribe/` in `middleware.rs`.
- status: gap -> `systems` resource watch.

## `/api/catalog`

- source: `projects/server/src/serve/openapi.rs:152`
- role: session.
- did: returned the role-filtered Managed Unit op catalog (`unit_surface::unit_catalog_json`).
- callers: `dispatch::cli::fetch_unit_ops` (CLI unit commands); test `http_open_endpoints.rs::catalog_returns_json_document`.
- status: gap -> `workloads` resource.

## `/api/catalog/version`

- source: `projects/server/src/serve/openapi.rs:163`; `projects/dispatch/src/catalog_cache.rs` (`CatalogVersion`, `CatalogDiskCache`, `VERSION_PATH`)
- role: session.
- did: returned `{epoch, generation, version, role, canMutate}` so the CLI could cache `/api/catalog` and `/api/mcp/catalog` on disk per daemon.
- callers: `dispatch::cli::catalog_json` (deleted with the plugin and unit CLI).
- status: gap -> `?watch=true` streams.

## `db-shared` store dialects (MySQL, Postgres)

- source: `projects/db-shared` (`Store`, `Dialect`, `MysqlStore`, `PostgresStore`, `SqliteStore`, `migrate`, `provision_member_role`, `PoolPolicy`, breaker); test `projects/db-shared/tests/dialects.rs`; CI job `db-dialects` in `.github/workflows/ci.yml`
- did: ran one migration source against SQLite, Postgres and MySQL behind a `Store` trait with pooled acquire/statement timeouts and a circuit breaker, and provisioned a per-member database role (`CREATE ROLE` on Postgres, `CREATE USER ... REQUIRE SUBJECT` on MySQL).
- now: the crate is deleted. `mysql_async`, `mysql_common`, `tokio-postgres` and `postgres-protocol` are out of the graph. Orca stores data only in SQLite and raft.
- callers: none outside its own tests and the CI job.
- status: gap -> none planned; the authoritative store is openraft over SQLite.

## Remote database schema viewer (`db-remote`, `schema_databases`)

- source: `projects/db-remote` (`view::build_schema_response`, `view::build_schema_domains`, `types`, `tls_postgres`); `projects/db/src/schema_databases.rs`; `projects/db/src/startup.rs` (`migrate_toml_schema_databases_to_db`); table dropped by `projects/db/migrations/20261231000300__drop_schema_databases.up.sql`
- did: introspected tables, columns and foreign keys of configured MySQL (native or `docker exec mysql`), Postgres and SQLite databases into `SchemaTab`s, with per-database TLS (`verify`, CA file, disabled) and domain files; imported `[schema.databases]` from `orca.toml`.
- now: the crate, the `schema_databases` table and the `orca.toml` import are deleted. Existing rows are dropped by the migration.
- callers: none; its tools were already off the surface and `server/src/link_all.rs` only linked the crate.
- status: gap -> none planned.

## `plugin_toolkit::socketio`

- source: `projects/plugin-toolkit/src/socketio.rs` (`SocketConfig`, `SocketSession::{connect, connect_with, emit, emit_args, emit_ack, emit_ack_args, disconnect}`, `PushHandler`), feature `socketio` over `rust_socketio`
- did: socket.io v4 client with untyped JSON emit, emit-with-ack and per-event push callbacks, optional invalid-cert TLS.
- now: replaced by `plugin_toolkit::stream_client` (feature `stream-client`): `StreamClient<P: Protocol>` over `tokio-tungstenite` with typed events in and out, request/reply correlation, reconnect with backoff, bounded event and command buffers and `CancellationToken` cancellation. `SocketIo<In, Out>` is the engine.io v4 / socket.io adapter; events are serde enums tagged `event` with `args` content, acks decode through `StreamClient::ask`. `plugin-toolkit/src/delegated_ws.rs` stays separate: its socket is owned by the host (`plugin-loader/src/ws.rs`), not the plugin.
- callers: `argyle-labs/dockge` (feature `socketio`); `argyle-labs/.github` `ci-image/warm/Cargo.toml` (feature `socketio`).
- status: gap -> port dockge and the CI warm image to `stream-client` in the plugin cutover.

# Fixed seam surfaces (dispatch)

These had no OpenAPI entry; MCP and CLI only, plus `/api/v1/<tool>`. Each
dispatched to the registered providers of a `contract` seam. All flags not
listed are false; none had a second factor.

## `diagnostics.diagnose`

- source: `projects/dispatch/src/diagnostics_surface.rs:12`; CLI `projects/dispatch/src/cli.rs:375` (`dispatch_diagnostics`)
- role any; read-only; risk low; not sensitive; no dry run; any system.
- args (`contract::diagnostics::DiagnoseArgs`): `provider`: string, optional. Restrict to a single provider by registry name; omitted means all providers.
- output: `{findings: [Finding]}` from `contract::diagnostics::diagnose`.
- does: runs every registered `DiagnosticsProvider` and returns typed findings with repair specs. Providers do their own probing.
- callers: CLI `orca diagnostics diagnose`; MCP; tests in `diagnostics_surface.rs`, `cli.rs`, `registry.rs`, `tool_roles.rs`, server `middleware.rs`.
- status: gap -> `health.findings` on each resource, or a `findings` resource.

## `diagnostics.repair`

- source: `projects/dispatch/src/diagnostics_surface.rs:13`
- role admin; mutates; risk medium; not sensitive; no dry run.
- args (`RepairArgs`): `provider`: string, required. Provider registry name that owns the repair. `repair_id`: string, required. The `RepairSpec.id` to run. `confirm`: bool, optional, default false. Required to execute a non-automatic delegated repair; without it the outcome is plan-only.
- output: `contract::diagnostics` repair outcome.
- does: runs one repair through its provider's `repair`.
- callers: CLI `orca diagnostics repair`; MCP; tests as above.
- status: gap -> remediation actions on findings (plans).

## `ups.state`

- source: `projects/dispatch/src/ups_surface.rs:12`
- role any; read-only.
- args (`contract::ups::UpsQueryArgs`): `provider`: string, optional, all providers when omitted. `id`: string, optional, all UPSes when omitted.
- output: `{states: [UpsState]}` (battery charge, runtime, load, on-battery).
- does: reads live UPS state across `UpsProvider`s.
- callers: CLI `orca ups state`; MCP; tests in `ups_surface.rs`, `cli.rs`.
- status: gap -> a `ups` resource (computed state).

## `ups.config`

- source: `projects/dispatch/src/ups_surface.rs:13`
- role any; read-only.
- args: `UpsQueryArgs` as for `ups.state`.
- output: `{configs: [UpsConfig]}` (thresholds, kill-power).
- does: reads UPS shutdown config across providers.
- callers: CLI `orca ups config`; MCP.
- status: gap -> `ups` resource get.

## `ups.configure`

- source: `projects/dispatch/src/ups_surface.rs:14`
- role admin; mutates.
- args (`UpsConfigSetArgs`): `provider`: string, required. `config`: `UpsConfig`, required; only set fields change.
- output: `UpsConfigOutcome`.
- does: applies a UPS config through its provider.
- callers: CLI `orca ups configure`; MCP.
- status: gap -> `ups` resource patch.

## `tunnel.list`

- source: `projects/dispatch/src/tunnel_surface.rs:12`; CLI `cli.rs:462` (`dispatch_tunnel`)
- role any; read-only.
- args (`contract::tunnel::TunnelQuery`): `id`: string, optional. Restrict to one tunnel.
- output: tunnels (device, address, peers, handshakes) plus `errors` for failed providers.
- does: lists firewall-side tunnels across `TunnelProvider`s.
- callers: CLI `orca tunnel list`; MCP.
- status: gap -> `tunnels` resource list.

## `tunnel.apply`

- source: `projects/dispatch/src/tunnel_surface.rs:13`
- role admin; mutates; dry run supported (the surface strips `dryRun` and reports a plan).
- args (`TunnelApply`): `provider`: string, required. `tunnel_id`: string, required. `local_address`: CIDR string, required. `peer`: `PeerSpec`, required. `dns`: string list.
- output: apply outcome.
- does: applies local address, peer and DNS to one tunnel on the named provider (firewall I/O by the plugin).
- callers: CLI; MCP; registry shadowing tests.
- status: gap -> `tunnels` resource patch.

## `tunnel.port_alias_set`

- source: `projects/dispatch/src/tunnel_surface.rs:14`
- role admin; mutates; dry run supported.
- args (`PortAliasSetArgs`): `provider`: string, required. `set`: `PortAliasSet` (alias name and exact port list), required.
- output: outcome.
- does: sets a firewall port alias to an exact port list via the provider.
- callers: CLI; MCP.
- status: gap -> a `port-aliases` sub-resource of `routes` or `networks`.

## `vpn.session`

- source: `projects/dispatch/src/vpn_surface.rs:12`
- role admin; mutates; dry run supported.
- args (`contract::vpn::SessionArgs`): `provider`: string, required. `session`: `SessionReq` (client public key), required.
- output: endpoint, server key and addresses.
- does: opens a VPN session via the named `VpnProvider` (external VPN API).
- callers: CLI `orca vpn session`; MCP.
- status: gap -> `vpn-sessions` resource create.

## `vpn.port_forward`

- source: `projects/dispatch/src/vpn_surface.rs:13`
- role admin; mutates; dry run supported.
- args (`PortForwardArgs`): `provider`: string, required. `port_forward`: `PortForwardReq` (session), required.
- output: the forwarded port.
- does: requests a forwarded port on a session's server via the provider.
- callers: CLI `orca vpn port-forward`; MCP.
- status: gap -> `vpn-sessions/{id}/port-forward` sub-resource action.

## Managed Unit ops (`<kind>.<verb>`)

- source: `projects/dispatch/src/unit_surface.rs` (1818 lines; `unit_ops` at 160, `ops_for_verb` at 176, `unit_dispatch`, `register_unit_commands`); CLI `cli.rs:340-373,747-809` (`fetch_unit_ops`, `dispatch_unit`, `build_unit_args`, `run_unit`); server `main.rs:851-870`
- names: built at runtime from `contract::unit::catalog()`: `<kind>.list`, `<kind>.detail`, `<kind>.delete`, `<kind>.create|update|upsert`, and `<kind>.<action>` for each declared action (for example `vm.start`, `container.exec`).
- role: list and detail any; create, update, upsert, delete admin and mutating. Only delete supported dry run.
- args: from each provider's `KindDeclaration` schemas, plus `id` (unit name or manager-native id, resolved to the owning manager), `systemId` (run on that member), `dryRun` on delete.
- output: `contract::unit::VerbOutcome` or unit descriptors.
- does: resolves the unit to its `UnitProvider` (docker, proxmox, unraid plugins) within `unit_resolve_timeout` and invokes the verb.
- callers: CLI `orca <kind> <verb>`; MCP; `/api/catalog`; tests in `unit_surface.rs`, `cli.rs`, `registry.rs`, `tool_roles.rs`.
- status: gap -> `workloads` resource (verbs) and its sub-resource actions.

# Tools

## `spec.detail`

- id `1db2aa28-5b56-7871-96fe-47a67d3fd2a0`; REST `POST /api/v1/spec.detail`; source `projects/server/src/spec_detail.rs:43`
- flags: local-only=False, mutates=False, risk=low, role=any, second-factor=False, sensitive=False
- args:
  - `format`: json, optional
  - `repo`: string|null, optional, default `null`. `format=graphql`: the repo whose `<repo>.graphql` schema to parse.
- output: `spec`: string, `enums`: array<object>, `inputs`: array<object>, `mutations`: array<object>, `queries`: array<object>, `repo`: string, `subscriptions`: array<object>, `types`: array<object>
- does: With `format=openapi` returns orca's own OpenAPI document as a string; with `format=graphql` parses a registered `<repo>.graphql` SDL (via the `spec` crate) into types, queries and mutations. Reads the specs registry on disk; no writes.
- callers: CLI `orca spec detail`; MCP; no crate callers; unit test in the same file
- status: gap -> `/v1/openapi.json` (openapi); a `specs` resource sub-view (graphql)

## `plugin.data.list`

- id `76c6694b-5034-7eaa-a327-b0ca2d295d11`; REST `POST /api/v1/plugin.data.list`; source `projects/runtime/src/plugins.rs:68`
- flags: local-only=False, mutates=False, risk=low, role=any, second-factor=False, sensitive=False
- args:
  - `tier`: string|null, optional, default `null`. Filter by tier (omit for all).
- output: `plugins`: array<object>
- does: Lists rows of the `plugins` table, optionally filtered by tier, each with its stored credential keys (never values) and data keys. Reads orca.db only.
- callers: CLI `orca plugin data list`; MCP; tests in the same file
- status: replaced-by `plugins.list`

## `plugin.data.detail`

- id `1e338e88-3221-76df-bd22-423bd7135ca4`; REST `POST /api/v1/plugin.data.detail`; source `projects/runtime/src/plugins.rs:106`
- flags: local-only=False, mutates=False, risk=low, role=any, second-factor=False, sensitive=False
- args:
  - `dataKey`: string|null, optional. Fetch the value of a specific data key.
  - `id`: string, required
- output: `dataValue`: json, `plugin`: object
- does: Shows one plugin row and, with `data_key`, the JSON value stored at that key in `plugin_data`. Reads orca.db only.
- callers: CLI; MCP; tests in the same file
- status: replaced-by `plugins.get`, `plugins.data.list`

## `plugin.data.create`

- id `4d400fd2-b6e6-75da-a64b-379b8f4b72cd`; REST `POST /api/v1/plugin.data.create`; source `projects/runtime/src/plugins.rs:153`
- flags: dry-run=plan, local-only=False, mutates=True, risk=medium, role=admin, second-factor=False, sensitive=False
- args:
  - `instanceId`: string|null, optional. Optional instance id override (defaults to the manifest's id).
  - `manifest`: string, required. Manifest URL or local file describing the plugin to install.
- output: `id`: string, `changes`: array<object>, `confirmation`: json, `detailed`: boolean, `dryRun`: boolean, `expiresAtMs`: integer|null, `howToExecute`: string, `inputs`: json, `planId`: string|null, `reaches`: array<string>, `refusals`: array<object>, `replay`: json or null, `risk`: json, `summary`: string, `tool`: string
- does: Installs a plugin from a manifest URL or file via `runtime::install::install_plugin`, refusing an existing `instance_id`. Writes the `plugins` and deps tables.
- callers: CLI; MCP; tests in the same file
- status: replaced-by `plugins.create --source manifest --from <path or TOML>`

## `plugin.data.update`

- id `0da9c1ec-f74e-7d87-b413-752a56eda944`; REST `POST /api/v1/plugin.data.update`; source `projects/runtime/src/plugins.rs:241`
- flags: dry-run=plan, local-only=False, mutates=True, risk=medium, role=admin, second-factor=False, sensitive=True
- args:
  - `credKey`: string|null, optional. Store a credential value. `cred_key` + `cred_value`.
  - `credSync`: boolean, optional, default `false`. Sync stored credentials to the plugin's runtime environment.
  - `credValue`: string|null or object, optional
  - `dataKey`: string|null, optional. Set a plugin data entry. `data_key` + `data_value` (JSON, REST/MCP only).
  - `dataValue`: json, optional
  - `enabled`: boolean|null, optional. Enable / disable the plugin.
  - `id`: string, required. Plugin id to modify.
- output: `applied`: array<string>, `id`: string, `changes`: array<object>, `confirmation`: json, `detailed`: boolean, `dryRun`: boolean, `expiresAtMs`: integer|null, `howToExecute`: string, `inputs`: json, `planId`: string|null, `reaches`: array<string>, `refusals`: array<object>, `replay`: json or null, `risk`: json, `summary`: string, `tool`: string
- does: Toggles `enabled`, stores a credential (`cred_key`+`cred_value`), syncs credentials into the plugin runtime (`db::plugin_creds::sync`), or sets a `plugin_data` JSON entry. Returns the list of applied changes.
- callers: CLI; MCP; tests in the same file
- status: replaced-by `plugins.patch` (enabled), `plugins.data.create` (data); credentials are secrets named `<plugin>.<key>` (`secrets` resource), resolved through `contract::secret_resolver` (every backend); migration `20261231000000__plugin_credentials_to_secrets` copies the old rows

## `plugin.data.delete`

- id `26865651-6e79-7fc9-89f8-a4018b41783a`; REST `POST /api/v1/plugin.data.delete`; source `projects/runtime/src/plugins.rs:333`
- flags: dry-run=plan, local-only=False, mutates=True, risk=medium, role=admin, second-factor=False, sensitive=False
- args:
  - `credKey`: string|null, optional. Remove a stored credential by key (leaves the plugin in place).
  - `dataKey`: string|null, optional. Remove a stored data entry by key (leaves the plugin in place).
  - `id`: string, required
- output: `applied`: array<string>, `id`: string, `changes`: array<object>, `confirmation`: json, `detailed`: boolean, `dryRun`: boolean, `expiresAtMs`: integer|null, `howToExecute`: string, `inputs`: json, `planId`: string|null, `reaches`: array<string>, `refusals`: array<object>, `replay`: json or null, `risk`: json, `summary`: string, `tool`: string
- does: Removes one credential or data entry, or with neither key removes the whole plugin via `runtime::install::remove_plugin` (rows and deps).
- callers: CLI; MCP; tests in the same file
- status: replaced-by `plugins.data.create` without `value` (data), `plugins.delete` (the plugin)

## `plugin.detail`

- id `7e678b5b-76bb-70ad-af32-a8ff63e7aef8`; REST `POST /api/v1/plugin.detail`; source `projects/system-plugins/src/plugin_manager.rs:1085`
- flags: local-only=False, mutates=False, risk=low, role=any, second-factor=False, sensitive=False
- args:
  - `name`: string, required. Plugin / target-software name to inspect.
- output: `catalog`: object or null, `installedVersion`: string|null, `loadError`: object or null, `name`: string, `orcaCompat`: string|null, `remedy`: object or null, `sideloaded`: boolean, `status`: json, `targetCompat`: string|null, `tools`: array<object>
- does: Full record for one plugin: catalog entry joined with installed and loaded state, full tool list, compat ranges and load error. Reads the cached catalog and the install dir.
- callers: CLI `orca plugin detail`; MCP; remediation text in plugin_manager.rs and install_guard.rs (now point at `plugin.list`); tests in plugin_manager.rs
- status: replaced-by `plugins.get`

## `plugin.create`

- id `18542d87-6fff-78a8-aab9-af965a7d2699`; REST `POST /api/v1/plugin.create`; source `projects/system-plugins/src/plugin_manager.rs:1389`
- flags: dry-run=report, local-only=False, mutates=True, risk=medium, role=admin, second-factor=False, sensitive=False
- args:
  - `action`: json, required
  - `args`: json, optional, default `null`. `invoke`: argument object forwarded verbatim to the plugin verb. On the CLI, pass a JSON object string (`--args '{"node":"node-13"}'`).
  - `file`: string|null, optional, default `null`. `install`: absolute path to an executable plugin to **sideload**. Needs `name`; without it the file is only probed.
  - `name`: string|null, optional, default `null`. `install`: the plugin's name — the catalog entry to fetch (alone), or the name a `file` sideload must declare in its handshake.
  - `prereleases`: json, optional
  - `replace`: boolean, optional, default `false`. `install` with `--file`: allow overwriting an already-installed plugin with the same name.
  - `tool`: string|null, optional, default `null`. `invoke`: fully-qualified verb of a loaded plugin, e.g. `proxmox.put_set_timezone`.
  - `unsigned`: json, optional
  - `version`: string|null, optional, default `null`. `install` with `--name`: explicit plugin version/tag. Omit for newest.
- output: `installedPath`: string, `loadedLive`: boolean, `signed`: boolean, `software`: string, `tools`: array<string>, `version`: string, `result`: json, `tool`: string, `changes`: array<object>, `confirmation`: json, `detailed`: boolean, `dryRun`: boolean, `expiresAtMs`: integer|null, `howToExecute`: string, `inputs`: json, `planId`: string|null, `reaches`: array<string>, `refusals`: array<object>, `replay`: json or null, `risk`: json, `summary`: string
- does: `action=install` sideloads an executable (`file`+`name`, handshake via plugin-loader, copies into the install dir, pins tool_calls) or installs from the catalog (`install_from_catalog`, GitHub/Gitea release fetch with signature check). `action=invoke` runs a loaded plugin verb by name through `plugin_loader::dispatch`, the mesh seam for peer plugin verbs. Dry run returns a generic ExecutionPlan.
- callers: CLI; MCP; mesh listener special-cases `plugin.create`+`invoke` (mesh/src/listener.rs, other slice); inventory-tests peer_forward_execute.rs and inventory.rs; wire_compat test
- status: replaced-by `plugins.create` (catalog install); sideload and invoke have no replacement: plugin verbs are internal to seams

## `plugin.delete`

- id `cc066324-da54-7e17-a089-c2c9d919cc0e`; REST `POST /api/v1/plugin.delete`; source `projects/system-plugins/src/plugin_manager.rs:2565`
- flags: dry-run=plan, local-only=False, mutates=True, risk=medium, role=admin, second-factor=False, sensitive=False
- args:
  - `action`: json, optional
  - `name`: string, optional, default `""`. `target_software` name of the plugin to remove, e.g. `"jellyfin"`.
- output: `droppedTables`: array<string>, `removedFromDisk`: boolean, `revokedGrants`: array<string>, `software`: string, `unloaded`: boolean, `changes`: array<object>, `confirmation`: json, `detailed`: boolean, `dryRun`: boolean, `expiresAtMs`: integer|null, `howToExecute`: string, `inputs`: json, `planId`: string|null, `reaches`: array<string>, `refusals`: array<object>, `replay`: json or null, `risk`: json, `summary`: string, `tool`: string
- does: Deletes the plugin executable from the install dir, unregisters its tools, and with `action=purge` deletes its stored data rows in one transaction. Idempotent.
- callers: CLI; MCP; inventory-tests inventory.rs; tests in plugin_manager.rs
- status: replaced-by `plugins.delete`

## `plugin.file_fetch`

- id `0fa90759-6f38-7d69-b36f-791640de04b8`; REST `POST /api/v1/plugin.file_fetch`; source `projects/system-plugins/src/plugin_manager.rs:2676`
- flags: dry-run=plan, local-only=False, mutates=True, risk=medium, role=admin, second-factor=False, sensitive=False
- args:
  - `name`: string, optional, default `""`. Plugin name, resolved via the catalog (same lookup as every other `plugin.*` tool).
  - `path`: string, optional, default `""`. File path within the repo root.
  - `ref`: string|null, optional. Explicit git ref/tag/branch. Omit for the repo's default branch.
- output: `blobSha`: string|null, `content`: string, `refRequested`: string|null, `changes`: array<object>, `confirmation`: json, `detailed`: boolean, `dryRun`: boolean, `expiresAtMs`: integer|null, `howToExecute`: string, `inputs`: json, `planId`: string|null, `reaches`: array<string>, `refusals`: array<object>, `replay`: json or null, `risk`: json, `summary`: string, `tool`: string
- does: Fetches one raw file (for example `compose.yml`) from a plugin's repo at a ref through the GitHub or Gitea contents API resolved by `release_source_api`. External HTTP only.
- callers: MCP; plugin install flows that need compose files (by name, no Rust callers)
- status: gap -> a `plugins/{id}/files` sub-resource

## `plugin.list`

- id `8ce5360c-ab9d-7d84-9677-e472c4859035`; REST `POST /api/v1/plugin.list`; source `projects/system-plugins/src/plugin_manager.rs:1057`
- flags: local-only=False, mutates=False, risk=low, role=any, second-factor=False, sensitive=False
- args:
  - `cursor`: string|null, optional, default `null`. Opaque cursor from a previous page's `nextCursor`. Omit for the first page.
  - `limit`: integer|null, optional, default `null`. Max plugins to return this page (clamped to [1, 200]; default 50).
- output: `nextCursor`: string|null, `plugins`: array<object>, `total`: integer|null
- does: Thin paginated list of the catalog joined with installed and loaded plugins. Kept.
- callers: system-lifecycle fleet_update.rs runs it on every target during `system.update`; views overviews.rs and source.rs; inventory-tests db_latency_budget.rs
- status: BLOCKER: self-update calls it per member; replace with `plugins` resource list, then delete

## `plugin.update`

- id `70cc8d12-ff1c-7b7d-b877-6ed9ab64c208`; REST `POST /api/v1/plugin.update`; source `projects/system-plugins/src/plugin_manager.rs:2225`
- flags: dry-run=report, local-only=False, mutates=True, risk=medium, role=admin, second-factor=False, sensitive=False
- args:
  - `allSystems`: boolean|null, optional. Update plugins on every system; each resolves its own versions.
  - `expectedDigests`: array<object>, optional, default `[]`. The sha256 digests `version` was verified with on the rollout controller. When set, the downloaded plugin must match one of them.
  - `id`: string|null, optional. System to update plugins on. Omit for this system.
  - `name`: string|null, optional. Catalog / target-software name of the plugin to update. Omit to update every installed plugin.
  - `prereleases`: json, optional
  - `unsigned`: json, optional
  - `version`: string|null, optional, default `null`. Explicit version/tag to move to (e.g. `0.1.1-rc.2`). Omit for the newest release on the resolved channel (same semantics as `plugin.install`).
- output: `errors`: array<string>, `executed`: boolean, `installedVersion`: string|null, `loadError`: object or null, `name`: string, `note`: string, `rows`: array<object>, `targetVersion`: string, `updateAvailable`: boolean
- does: Updates one installed plugin (or the fleet scope) to the newest or pinned release; dry run reports the target. Kept.
- callers: system-lifecycle fleet_update.rs (`probe_or_apply`) during `system.update`; system fleet.rs hook; views plugin_updates.rs; inventory-tests peer_forward_execute.rs
- status: BLOCKER: self-update calls it per member; replace with `plugins` patch `version`, then delete

## `plugin.serve_asset`

- id `38b2ecf7-9e53-7898-ba43-32ca7430878b`; REST `POST /api/v1/plugin.serve_asset`; source `projects/system-plugins/src/plugin_manager.rs:2405`
- flags: local-only=False, mutates=False, risk=low, role=any, second-factor=False, sensitive=False
- args:
  - `name`: string, required. Plugin name (also its `target_software` and release-asset prefix).
  - `prerelease`: boolean, optional, default `false`. Include prerelease (`-rc`) tags when resolving the newest release.
  - `repo_url`: string, required. Ignored: the holder resolves the repo from its own catalog by `name`.
  - `target`: string, required. Rust target triple of the REQUESTER (e.g. `x86_64-unknown-linux-musl`). The holder may be a different arch, so the caller MUST specify the asset it needs.
  - `version`: string|null, optional. Explicit version/tag (leading `v` optional). Omit for the newest release.
- output: `asset_b64`: string, `minisig`: string|null, `sha256`: string, `version`: string
- does: Fetches a plugin release asset with this member's github token and returns it base64 with its sha256 for a peer without a token. Kept.
- callers: `delegate_plugin_fetch` in plugin_manager.rs over the mesh (install_from_catalog, maintenance, fleet update); mesh wire_compat.rs; inventory-tests inventory.rs
- status: BLOCKER: members without a github token cannot install or update plugins during self-update without it; replace with a mesh-internal seam, then delete

## `code.search`

- id `01a29bf4-3e2e-7e43-a4f6-7c4f55ba1f7d`; no REST path (dev only); source `projects/dev/src/code_search.rs:302`
- flags: role admin, dev_only, read-only, not sensitive, no dry run; network roots run on the mounting member over mesh peer dispatch.
- args, output and behavior: see "Developer tools" below.
- callers: MCP and CLI in dev mode; local-model agents; tests `dev/src/surface_tests.rs` and in-file.
- status: gap -> a dev `files` search seam op, if it returns.

## `code.files`

- id `01a29bf4-3e3a-7387-87f2-60bf71de8cff`; no REST path (dev only); source `projects/dev/src/code_files.rs:129`
- flags: role admin, dev_only, core_planned false, risk low, read-only.
- args, output and behavior: see below.
- callers: as `code.search`.
- status: gap -> the `files` resource list with filters.

## `web.search`

- id `01a29bf4-3e46-7486-900d-346014acc365`; no REST path (dev only); source `projects/dev/src/web_search.rs:117`
- flags: role admin, dev_only, read-only.
- args, output and behavior: see below. External I/O: `GET <baseUrl>/search?format=json` on SearXNG.
- callers: as `code.search`.
- status: gap -> a search seam op served by the searxng plugin.

Also deleted with these tools, used by nothing else: `dev/src/file_filter.rs`, `file_kind.rs`, `root_scan.rs`, `search_roots.rs`, `searxng.rs`, and the `grep-*`, `ignore`, `rustix`, `url`, `storage`, `db` deps of `orca-dev`.

## Developer tools (removed docs from 06-dev-mode.md)

All three require the `admin` role.

### Search roots

Both file tools search only the configured roots. Config row `dev`/`search_roots`:

```json
{"roots": [
  {"name": "orca", "path": "~/code/argyle-labs/orca"},
  {"name": "notes", "path": "/srv/notes"},
  {"name": "nas-books", "mount": "<storage.mount id>", "network": true}
]}
```

- A root has exactly one of `path` (absolute after `~/` expansion) or `mount` (an
  orca-managed NFS/SMB placement id from `storage.mount.*`). Names are unique.
- Without the row there is one root, `orca`, at the source checkout the binary
  was built from.
- Roots are canonicalized before a walk. The walk never follows symlinks, never
  crosses into another filesystem, and never yields `..`, so nothing outside a
  root is reachable. A root inside `/proc`, `/sys` or `/dev` is unavailable, and
  those trees are skipped during a walk.
- Globs are relative to the root. An absolute glob or one with a `..` segment is
  refused.
- Hidden files are included; `.gitignore` still applies.
- Only regular files and directories are returned. A file is opened with
  `O_NONBLOCK | O_NOFOLLOW` and re-checked as a regular file on the open handle.
  Kind detection and content search read that handle, so a FIFO, socket, device
  or a file swapped for a symlink after the walk is skipped rather than hanging or
  escaping the root.
- Every root has a wall-clock budget (`timeoutSecs`, 1-600, default 30). When it
  runs out, the root is reported `timed_out` and the other roots still complete.
- At most 4 scans per tool run at once. A call beyond that fails with a `busy`
  error instead of queueing behind timed-out workers.

**Network (mount) roots** are opt-in:

- One is searched when its row sets `network: true` or the call passes
  `network=true`. Otherwise it is reported `skipped`.
- orca resolves the mount with `storage.mount.detail`. A disabled mount, or one
  whose health is not `ok`/`write_denied`, is reported `unavailable`.
- The search runs on the member that mounts it: locally if that is this host,
  otherwise as the same tool call on that member over mesh peer dispatch. The
  files never travel.
- The member doing the search uses the same `timeoutSecs`. The caller waits that
  long plus a grace period and a margin, so the member's answer arrives.

Both tools answer `{results, truncated, roots}`. `roots[]` holds
`{root, status, detail?}`, where `status` is one of `searched`, `truncated`,
`timed_out`, `skipped` or `unavailable`.

### Filters and kinds

Both tools take these filters:

- `minSize` / `maxSize` in bytes;
- `modifiedAfter` / `modifiedBefore` as RFC 3339 instants (bounds are inclusive);
- `kind`, a list of `FileKind`s.

`code.files` also takes `entryType` (`file`, `dir` or `any`). Size and kind
filters never match a directory.

`FileKind` is judged from the first 8 KiB of content (magic bytes and container
probes such as the EPUB mimetype or the MP4 `ftyp` brand):

> `ebook`, `comic`, `audiobook`, `music`, `video`, `image`, `subtitle`,
> `document`, `archive`, `backup`, `config`, `code`, `executable`, `database`,
> `text`, `empty`, `other`

UTF-8, UTF-16 (with a BOM) and Latin-1 content counts as text. A zero-byte file is
`empty`, never a mismatch.

The extension only refines a kind the content supports; for example a zip named
`.cbz` is a `comic`. When the extension claims a kind the content contradicts,
the result is the content's kind, with `kindMismatch: {byExtension, byContent}`.

#### `code.search`

In-process content search with the ripgrep engine (`grep-searcher`,
`grep-regex`, `ignore`). It honors `.gitignore` (in and out of a git checkout)
and skips binary files and files over `maxFileSize`. The searcher's line buffer
is capped (8 MiB), so a file with an overlong line is skipped rather than
buffered.

| Arg | Type | Default |
|---|---|---|
| `pattern` | string, required | |
| `mode` | `literal` \| `regex` | `literal` |
| `case` | `smart` \| `sensitive` \| `insensitive` | `smart` |
| `include` / `exclude` | gitignore-syntax globs | none |
| filters | see above | none |
| `context` | 0-10 lines | 0 |
| `maxResults` | 1-2000 | 200 |
| `root` | root names | every root |
| `maxFileSize` | 1 to 268435456 bytes | 16777216 |
| `network`, `timeoutSecs` | see above | off, 30 |

Each match carries `root`, `path` (root-relative), `line`, `column` (1-based
byte), `preview`, `before`/`after` context lines, `kind` and `kindMismatch`.
`truncated` is true when the cap stopped the search.

#### `code.files`

A finder over the same roots. It takes:

- `glob` (gitignore syntax: `*.rs` matches at any depth, `projects/**/lib.rs` is
  anchored; omit it to match everything);
- `exclude`, `entryType`, the filters, `maxResults` (1-2000, default 500),
  `root`, `network` and `timeoutSecs`.

Each entry carries `root`, `path`, `entryType`, `size`, `modified`, and for files
`kind` and `kindMismatch`.

#### `web.search`

Searches through a web-search backend: `query`, `maxResults` (1-50, default 10),
`category` (`general`, `it`, `science`, `news`, `videos`), `timeRange` (`day`,
`week`, `month`, `year`). Returns `title`, `url`, `snippet`, `engine` per result
and `rejected`, the number of backend results dropped because their URL was not
an `http(s)` URL with a host and no userinfo. Titles are clipped to 300
characters and snippets to 2000.

The backend is self-hosted SearXNG, called at
`GET <baseUrl>/search?format=json&q=…` through `net::http`. Its address is the
config row `web_search`/`searxng`:

```json
{"baseUrl": "http://searxng.lan:8080"}
```

The SearXNG plugin writes this row when it deploys the instance. Without it the
tool fails with `no web search backend configured`. SearXNG must have `json` in
`search.formats`; otherwise it answers 403 and the tool says so.

# Leftovers for other slices

- `runtime/src/install.rs` (`install_plugin`, `remove_plugin`) now has no callers; the `orca-plugins` crate can go when `server` and `inventory-tests` drop it.
- `dispatch::dynamic_tool_names`, `dynamic_tool_defs`, `dispatchable` and `peer_tools::peer_tools` stay public for `views/src/quick.rs` and mesh; they can go once those stop reading plugin tool names.
- `/docs.json` duplicates `/v1/openapi.json`; point `/docs` at `/v1/openapi.json` and delete it.
- Workspace deps `grep-matcher`, `grep-regex`, `grep-searcher` and `ignore` in the root `Cargo.toml` may now be unused.
- Tests that call the removed surfaces live outside this slice: `inventory-tests` (`inventory.rs`, `peer_forward_execute.rs`, `db_latency_budget.rs`), `mesh/src/listener.rs`, `mesh/src/wire_compat.rs`.

## Follow-up: `plugin_credentials` (expand, then contract)

- release N (this one): credentials are secrets named `<plugin>.<key>`; the migration `20261231000000__plugin_credentials_to_secrets` copies every row (its down deletes only the copies). The table, its read-only plugin policy (`plugin_db_policy.rs`), `plugin_toolkit::core_tables::plugin_creds` and the `orca mesh leave --wipe-all` wipe stay so the external mcp plugin keeps working.
- N+1: switch the external mcp plugin to `plugin_toolkit::secrets` with grants on `<plugin>.*`, then delete `core_tables::plugin_creds` and the `plugin_credentials` policy rule.
- N+2: drop the `plugin_credentials` table in a migration and remove it from the leave-wipe.
- status: open
