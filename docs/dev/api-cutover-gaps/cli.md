# API cutover gaps: CLI

Every CLI command this slice removed or renamed. The CLI is generated from `/v1`
resource registrations and calls the daemon over `/v1` REST only. Recover any
source with `git show 2c6eb6848:<file>`.

Status values: `renamed-to <command>`, `replaced-by <resource.verb>`, `gap -> <what should absorb it>`.

# Commands

## `orca system install`

- id: `system.install` (`24e64726-4e2b-796d-aea5-d1ff5b3e6ba6`)
- old: `orca system install [--service-user U] [--home-dir D] [--admin-pubkey K] [--port P]`
- new: `orca install` with the same flags (local clap subcommand, runs in-process)
- callers: `scripts/install.sh`, `Makefile` (`deploy`, `daemon-install`), `docs/install-runbook.md`, `docs/repo-structure.md` (all updated)
- status: renamed-to `orca install`

## `orca system uninstall`

- id: `system.uninstall` (`e17ce6a4-395d-7590-8796-030a670dec73`)
- old: `orca system uninstall [--action remove|kill]`
- new: `orca uninstall [--action remove|kill]`
- callers: `Makefile` (`daemon-uninstall`, updated); `projects/system-lifecycle/src/package.rs` (text)
- status: renamed-to `orca uninstall`

## `orca system update` and bare `orca update`

- id: `system.update`; alias table `dispatch::cli::CLI_ALIASES` (deleted)
- old: `orca system update [--id] [--version] [--fleet-option …] [--dev-source]`, `orca update`
- new: none
- callers: `projects/system-lifecycle/src/fleet_update.rs` tests `bare_orca_update_is_a_cli_alias_for_system_update` (uses `dispatch::cli::alias_target`, now deleted), `projects/system-lifecycle/src/{commands,package,system}.rs`, `projects/mesh/src/wire_compat.rs`, `docs/rollout.md`, `README.md`; the severed-daemon run-record recovery and progress tail in `dispatch/src/cli.rs` (deleted)
- status: replaced-by `systems` resource update action (built by the mesh slice)

## `orca system join`

- id: `system.join` (`projects/mesh/src/lib.rs` `mesh_create`)
- old: `orca system join --action init|offer|accept|connect …`
- new: none; `orca mesh …` local commands remain
- callers: `docs/mesh.md`, `docs/install-runbook.md`, `docs/fleet-wipe-rejoin-runbook.md`
- status: replaced-by `systems` resource join action (built by the mesh slice)

## `orca system list`, `orca system detail`

- ids: `system.list` (`projects/mesh/src/lib.rs` `mesh_list`), `system.detail` (`projects/system-lifecycle/src/system.rs`)
- old: `orca system list [--discovery|--pending]`, `orca system detail [--id]`
- new: none
- callers: `docs/mesh.md`, `docs/install-runbook.md`, `docs/fleet-wipe-rejoin-runbook.md`, `docs/force-update-runbook.md`, `docs/rollout.md`, `docs/learn/00-what-orca-is.md`, `projects/system/src/system_id.rs`, `projects/system-lifecycle/src/{daemon_latency,maintenance}.rs`
- status: replaced-by `systems.list` / `systems.get` (built by the mesh slice)

## `orca system mesh update`, `orca system mesh tier update`

- ids: `system.mesh.update`, `system.mesh.tier.update` (`projects/mesh/src/lib.rs`)
- new: none
- callers: `docs/mesh.md`, `docs/install-runbook.md`, `docs/fleet-wipe-rejoin-runbook.md`, `projects/db/src/replicate_engine.rs`, `projects/pki/src/lib.rs`, `projects/secrets/src/lib.rs` (text)
- status: replaced-by `systems.patch` tier (built by the mesh slice)

## `orca system serve_release`, `orca plugin serve_asset`

- ids: `system.serve_release`, `plugin.serve_asset`
- new: none (peer-to-peer tools; still dispatched over the mesh)
- callers: none on the CLI
- status: gap -> none needed on the CLI

## `orca plugin list`, `orca plugin update`

- ids: `plugin.list` (`8ce5360c-ab9d-7d84-9677-e472c4859035`), `plugin.update` (`70cc8d12-ff1c-7b7d-b877-6ed9ab64c208`), both deleted from `projects/system-plugins/src/plugin_manager.rs`
- old: `orca plugin list [--limit] [--cursor]`, `orca plugin update <name> [--id] [--all-systems] [--version] [--prereleases] [--unsigned]`
- new: `orca plugins list|get|watch`; `orca plugins updates create --id <name> [--system] [--all-systems] [--version] [--prereleases] [--unsigned]`; `orca plugins patch --id <name> [--enabled] [--pin] [--version]`; `orca plugins create --source catalog|manifest --from <name|path|TOML>` (install); `orca plugins delete --id <id>`
- callers: `projects/system-lifecycle/src/{fleet_update,target_roll}.rs` (moved to `plugins.list` / `plugins.updates.create`), remediation text in `projects/system-plugins/src/{install_guard,plugin_manager}.rs`, `PLUGINS.md`, `docs/plugin-authoring/manifest-plugins.md` (updated); `projects/system-lifecycle/src/daemon_latency.rs` (text); `projects/mesh/src/listener.rs` test names `plugin.update`
- status: replaced-by `plugins.list`, `plugins.get`, `plugins.updates.create`, `plugins.patch`, `plugins.create`, `plugins.delete`

## `orca plugin data …`

- ids: `plugin.data.list|detail|create|update|delete` (see [core.md](core.md))
- new: `orca plugins data list --id <plugin>`, `orca plugins data create --id <plugin> --key K [--value JSON]` (no `--value` removes the entry), `orca plugins patch --id <plugin> --enabled`
- callers: none left
- status: replaced-by `plugins.data.list`, `plugins.data.create`, `plugins.patch`, `plugins.create --source manifest`; credentials are secrets named `<plugin>.<key>` (see the `plugin_credentials` follow-up in [core.md](core.md))

## Every other `#[orca::tool]` CLI command

- old: `orca <domain> <verb>` generated by `register_op!` from `#[orca::tool]` (attribute `cli = manual|skip` deleted)
- new: only `/v1` resources get commands
- callers: plugins generated by `plugin-toolkit-build` (no longer emit `cli = "skip"`); `projects/inventory-tests` CLI-tree tests (deleted: `rollout_surface::every_rollout_verb_parses_on_the_cli`, three `dry_run_gate` CLI tests)
- status: gap -> each tool's owning resource

# Transport

## `POST /api/v1/{name}`

- old: tool REST route (`dispatch::registry::http_dispatch`, `RouteMount::Tools`), `DaemonClient::post_tool` / `get_json`, MCP stdio `call_core_tool_via_daemon`
- new: `DaemonClient::call` / `watch` over `/v1` (`tool_registry::resource::v1_call`); the MCP stdio bridge sends resource tools to the daemon over `/v1`
- callers: `projects/server/src/serve/middleware.rs` still gates `/api/v1/<tool>` paths (`TOOLS_PREFIX`, `BOOTSTRAP_ALLOWED_TOOL`, `LOGIN_TOOL_PATH`) and its tests; `projects/server/tests/integration/http_api_v1.rs` (deleted)
- status: deleted; middleware cleanup belongs to the auth slice
