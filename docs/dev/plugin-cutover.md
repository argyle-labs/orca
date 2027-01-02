# Plugin cutover to v1 seams

Every plugin ends up as a translation layer: it implements typed seams that core owns and registers no tools. Installing a plugin never changes the API surface. The plan and the per-seam catalog are in [plugin seams](../planned/plugin-seams.md); this page tracks the cutover one plugin at a time.

Each plugin depends on `orca` (the macros: `orca::object`, `orca::tool`, `orca::seam`, `orca::route`) and `orca-plugin-toolkit`, both from orca git `main`. Until `feat/api-cutover-final` merges they track that branch. A plugin that needs a seam core does not have yet tracks the core branch adding it.

Counts come from each plugin's working tree on 2027-01-01. "Tools" is hand-written `#[orca_tool]`/`#[orca::tool]` functions. "CRUD" is `endpoint_resource`/`orca::object(table)` registries, which generate `list`, `detail`, `create`, `update` and `delete`. "Generated" is tools a `build.rs` surface pass emits from a vendored OpenAPI spec.

## Order

Plugins are ordered from simplest to hardest. The order is roughly the number of bespoke tools, weighted by how many of them need a seam that does not exist yet.

| # | Plugin | Tools | CRUD | Generated | Seams today | Status |
|---|---|---|---|---|---|---|
| 1 | gitea | 31 | 1 | 482 | runner_host, diagnostics, notification_source | **cut over** on `feat/v1-seams` |
| 2 | nfs, s3, smb, onepassword, security, walrus, penguin, claude-code, arr | 0 | 0 | 0 | storage, secrets, security, diagnostics, agent_host | already seam-only |
| 3 | calibre-web, opnsense | 0 | 1 | 0 | media, service, tunnel | CRUD only |
| 4 | agents, kavita, komga, lazylibrarian, lmstudio, mqtt, openvpn, pi, traefik, uptime-kuma, whisper-ai, zigbee2mqtt, zwave-js-ui, bazarr, dockge, jellyplex-watched, kapowarr | 1 to 3 | 0 to 3 | 0 | service, media | one status or list tool each |
| 5 | libation, audiobookshelf, zot, syncthing, ollama, immich, mikrotik, tailscale, mylar3, hydra, nut | 2 to 6 | 0 to 3 | 0 | service, media, ups, security, replication | |
| 6 | sabnzbd, qbittorrent, ntfy, adguard, navidrome, unifi, mcp | 6 to 11 | 0 to 4 | 0 | service, notify | |
| 7 | caddy, jellyfin, homeassistant, garage | 12 to 18 | 1 to 3 | 0 | service | |
| 8 | plex, unraid, pbs | 18 to 32 | 1 to 3 | unraid: yes | backup, storage, topology, unit, ups | |
| 9 | docker | 37 | 2 | 0 | container_runtime, host_reclaim, topology, unit, subprocess_env | |
| 10 | proxmox | 19 | 1 | 646 | host_facts, topology | hardest |

## Per plugin

Each row names the tool, the seam verb that carries its job (existing, or **missing** with the seam core must add), and what gets deleted.

### 1. gitea (done)

Deleted: the 482-tool generated `gitea.*` surface (the `build.rs` surface pass and its `syn`/`quote`/`proc-macro2` build deps), all 31 hand-written tools, and the modules only they used: `backup`, `bot`, `deploy`, `dump`, `signing`, `release_pending`, and the runner host engine (`runner/{exec,health,host,layout,plan,release,render,tools}`). The plugin drops from 23,300 to 5,300 lines. The `libc` and `semver` dependencies go with them.

| Tool | Seam verb |
|---|---|
| `gitea.pr.list` | `forge.list_changes` (CI rollup per change) |
| `gitea.ci.status` | `forge.list_runs`, `forge.list_runners` |
| `gitea.release.list` | `forge.list_releases`, `release_host.release` |
| `gitea.release.runs` | `forge.list_runs` |
| `gitea.runner.list`, `gitea.runner.fleet` | `forge.list_runners`, `runner_host.runner_status` |
| `gitea.ci.failure` | `diagnostics.diagnose` (failing-PR findings, kept) |
| `gitea.ci.log` | `forge.job_log` |
| `gitea.release.pending`, `gitea.release.publish` | `release_host.list_pending`, `release_host.promote` (stable needs an approval) |
| `gitea.storage.detail`, `gitea.storage.remediate`, `gitea.actions.artifacts.delete`, `gitea.actions.artifacts.prune` | `diagnostics.diagnose` / `diagnostics.repair` (kept); disk usage comes from **missing** `host_facts` disk report |
| `gitea.admin.cron.exec` | run by `diagnostics.repair`; no standalone verb |
| `gitea.runner.install`, `uninstall`, `upgrade`, `heal`, `drain`, `adopt`, `gitea.runner.health` | `runner_host.install`, `upgrade`, `drain`, `remove`, `health` on a `runner` workload |
| `gitea.signing`, `gitea.signing.key`, `gitea.signing.status`, `gitea.update.style` | `forge.settings`, `forge.set_settings` |
| `gitea.bot.create`, `gitea.token.create` | `account` seam (service accounts and tokens) |
| `gitea.deploy` | `deploy_target` / `workload` |
| `gitea.backup`, `gitea.restore` | `backup` provider (never implemented; deleted) |
| generated `gitea.*` (482) | the `forge` verbs above; the rest is dead |

Implemented: `forge` (`list_repos`, `list_changes`, `list_issues`, `open_issue`, `set_issue_state`, `list_releases`, `list_runs`, `list_runners`), `change_host` (`open`, `status`), `release_host` (`release`, `list_pending`, `promote`), plus the existing `runner_host`, `diagnostics` and release-failure `notification_source`. Each request names a repository or forge by web URL, so the same verbs fit GitHub and GitLab.

Kept: the endpoint registry (`gitea.{list,detail,create,update,delete}`) until core owns instance registration.

### 2. Already seam-only

nfs, s3, smb (storage), onepassword (secrets), security (security), walrus, penguin (diagnostics), claude-code (agent_host, model_backend), arr. Nothing to delete. Confirm each builds against the cutover branch.

### 3. CRUD only

calibre-web (media, service), opnsense (service, tunnel). Only the endpoint registry, which moves with core instance registration.

### 4. One tool each

| Plugin | Tools | Seam verb |
|---|---|---|
| agents | `agents.install` | `agents` (core verb) |
| bazarr, dockge, jellyplex-watched, kapowarr, komga | one status tool | `service` status |
| kavita, lazylibrarian | library list | `library` |
| lmstudio | status | `model_backend` |
| mqtt, openvpn, pi, traefik, uptime-kuma, whisper-ai, zigbee2mqtt, zwave-js-ui | one status tool | `service` status |

### 5. Two to six tools

| Plugin | Tools | Seam verb |
|---|---|---|
| libation | `library.list`, `library.summary` | `library` |
| audiobookshelf | `libraries.list`, `series.audit`, `series.prune` | `library`; audit/prune are `health` findings and repairs |
| zot | `status`, `catalog`, `render_config` | `service`; catalog is **missing** `registry` (artifact store) |
| syncthing | `folders.health`, `ignores.check_pbs`, `ignore_perms.sync` | `replication`; checks are `health` |
| ollama | `create`, `update`, `models.list`, `status` | `model_backend`, `deploy_target` |
| immich | `status`, `assets.stats`, `assets.check`, `assets.scan`, `trash.list` | `library`; checks are `health` |
| mikrotik | `interface.list`, `vlan.list`, `system.detail`, `service.list`, `security.audit` | `network`, `security` |
| tailscale | `devices.list`, `devices.routes`, `dns.*` (3) | `network`, **missing** `dns` |
| mylar3 | `status`, `logs`, `configure`, `backlog.process`, `snatched.reconcile` | `acquire`, `app_logs`, settings |
| hydra | `deploy`, `status`, `configure`, `backup`, `restore` | `deploy_target`, `backup`, settings |
| nut | one status tool | `ups` |

### 6. Six to eleven tools

| Plugin | Tools | Seam verb |
|---|---|---|
| sabnzbd | `servers.{status,probe,sync}`, `incomplete.{status,sync}`, `warnings.status` | **missing** `download` seam; status/sync pairs are `health` |
| qbittorrent | `listen_port`, `temp_path`, `categories` status/sync pairs | **missing** `download` seam; pairs are `health` |
| ntfy | `send`, `install`, `update` | `notify`, `deploy_target` |
| adguard | `status`, `rewrite.{list,add,delete,set}`, `dns_config.{get,set}` | **missing** `dns` seam |
| navidrome | `server_info`, `libraries`, `library.scan`, `scan_status`, `now_playing`, `smart_playlist.*` (3) | `library`; playlists are **missing** `library.collection` |
| unifi | `sites`, `devices`, `clients` | `network` device/client items |
| mcp | `run`, `sync_specs`, `health` + CRUD | external MCP federation stays (see plugin seams); CRUD moves to instances |

### 7. Twelve to eighteen tools

| Plugin | Tools | Seam verb |
|---|---|---|
| caddy | `status`, `config.{get,export,persist}`, `route.{list,set,create,delete}`, `tls.ensure`, `adopt`, `reload` + CRUD | `route_realizer` (routes), **missing** `proxy` config with validated, reverting writes, **missing** `cert` |
| jellyfin | `install`, `update`, `server_info`, `libraries`, `transcode_health`, `memory_guard`, `storage.{check,repair}`, `backup`, `restore` | `deploy_target`, `library`, `backup`, `health` |
| homeassistant | `backups`, `backup.{check,status}`, `mount.{list,repair,heal}`, `repairs.list`, `install`, `upgrade`, `backup`, `restore` | `backup`, `storage` mounts, `health`, `deploy_target`, `home` |
| garage | `cluster.{health,status}`, `layout.{detail,apply}`, `bucket.*` (9), `key.*` (5) | `storage` (buckets, object clusters), `account` (keys), `cluster` |

### 8. Eighteen to thirty-two tools

| Plugin | Tools | Seam verb |
|---|---|---|
| plex | `server_info`, `libraries`, `discover`, `transcode_health`, `security.{audit,harden}`, `storage.{check,repair}`, `heal`, `install`, `update`, `restart`, `backup`, `restore`, `apt_repo_repair` | `library`, `security`, `health`, `deploy_target`, `backup`, `workload` restart |
| unraid | `share.{detail,cache}`, `mover_status`, `nfs_fsids`, `vm_availability`, `docker_status`, `schema`, `update`, `delete` + generated surface | `storage`, `workload` (its own docker seams), `host` |
| pbs | `datastore.*`, `namespace.*`, `task.*`, `group.*`, `snapshot.list`, `prune`, `gc.*`, `sync_job.*`, `verify_job.*`, `config_backup.*`, `host.{enroll,revoke}` + CRUD | `backup_target`, **missing** `task`, **missing** `schedule` (sync/verify jobs), `account` |

### 9. docker

37 tools: stack adopt/allow/grants/move/relocate/manifest/bindings/volumes, container inspect/compose/delete, engine resources/update, daemon config, image status, host probe/prepare, mount check/gate, label and manageability audits, install, backup, restore. Maps onto `workload` (containers and stacks as groups), `container_runtime`, `storage` mounts, `backup`, `host`, and `health` for the audits. Missing: `workload` plan/apply with stack moves, `host.prepare`.

### 10. proxmox

19 hand-written tools plus 646 generated from `specs/proxmox.openapi.json`. Maps onto `workload` (VM, LXC), `host`, `cluster`, `storage`, `backup`, `network`, `identity`, `cert`, `notify`, `logs`, `task`, `deploy_target`. The generated surface is deleted once those seams cover the operations the UI needs.

## Missing seams core must add

Grouped by the seam they extend. Each is generic: it names no vendor.

### Forge (partly added on `feat/forge-seam`)

- Added: `forge` with `list_repos`, `list_changes`, `list_issues`, `open_issue`, `set_issue_state`, `list_releases`, `list_runs`, `list_runners`. It reuses `change_host::ChangeRequest`, `release_host::ReleaseState` and `runner_host::RunnerActivity`.
- Added: `Page::from_fetched` and `PageParams::page_number`, for providers whose upstream API pages natively.
- `forge.job_log`: one CI job's cleaned log, paged.
- `forge.settings`: commit signing, merge style, branch protection, as typed settings.
- Release promotion policy in core: which drafts are pending and the approval to publish them, over `release_host`.
- CI runner lifecycle: install, upgrade, drain, adopt, uninstall and heal a runner as a `workload` kind, with host-side plan and apply in core.

### Network and DNS

- `dns`: records and rewrites (adguard, tailscale, opnsense).
- `proxy`: validated, atomic, auto-reverting reverse-proxy config (caddy, traefik).
- `cert`: issue and renew TLS certificates (caddy, proxmox).

### Media and acquisition

- `library.collection`: playlists and collections (navidrome, plex, jellyfin).
- `download`: download clients, with servers, categories and paths as typed settings (sabnzbd, qbittorrent).
- `acquire`: wanted lists and backlog processing (mylar3, lazylibrarian, the arr stack).

### Storage and backup

- `task`: long-running upstream tasks and their logs (pbs, proxmox).
- `schedule`: recurring jobs such as sync and verify (pbs).
- `registry`: container and artifact registries (zot).

### Core platform

- Instance registration in core: replaces every `endpoint_resource` CRUD set (about 40 plugins).
- `host_facts` disk usage per system, so plugins stop calling `system.health`.
- `health` findings with remediation: absorbs every `*_status`/`*_sync`, `*_check`/`*_repair` and audit tool.
- App settings and the plugin-private store: every `configure` tool.

## TODO: drop `execute` from plugin tool arguments

Core tools take `dryRun` only. The tool wrapper still maps `dryRun` onto an `execute` field a tool declares, for these out-of-tree plugins; delete that mapping once each has cut over:

- docker
- dockge
- homeassistant
- hydra
- komga
- mylar3
- pbs
- qbittorrent
- sabnzbd
- unraid
