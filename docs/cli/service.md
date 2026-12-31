# `orca service`

Manage service

## `orca service create`

Create a service artifact. `action=deploy` builds the backend's `WorkloadSpec` and places it on a matching deploy target — the service backend describes *what* to run; the deploy target runs it (composition, not duplication). `action=backup` snapshots a service instance's config/data, delegating to the backend's own backup engine (no duplicate logic here).

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no |  | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--action` | `deploy \| backup` | no |  | Which create action to run: `deploy` or `backup`. |
| `--service` | `SERVICE` | yes |  | Service provider name, e.g. `audiobookshelf`. |
| `--instance` | `INSTANCE` | yes |  | Instance name, unique within the provider. |
| `--route` | `ROUTES...` | no |  | Reachability routes, repeatable, each `kind:scheme://host[:port]` — e.g. `lan_v4:http://10.0.0.5:8990`, `fqdn:https://sonarr.example.com`, `tailscale_v4:http://100.64.0.5:8990`, `wireguard_v4:http://10.0.0.5:8990`. `kind` is any label (nothing whitelists kinds); the `lan_v4` route's port is the host bind for `workload_spec`, the rest are reach paths. Order is priority (index 0 = primary). |
| `--host` | `HOST` | no | `` | Deploy-target host the instance runs on. |
| `--runtime` | `RUNTIME` | no |  | Runtime the instance runs as (`docker`/`podman`/`lxc`/`vm`). Drives the backup path; absent = the backend's first declared runtime. |
| `--method` | `METHOD` | no |  | Backup method override (`tar`/`pbs`/…). Absent = auto-select (a Proxmox LXC/VM with PBS available routes to `pbs`, else `tar`). |
| `--token` | `TOKEN` | no | `` | API token / credential. |
| `--target-id` | `TARGET_ID` | no |  | `deploy`: UUID of the deploy target to launch on (see `deploy.list`). Absent = the single target matching `--host` + `--runtime`. |
| `--loopback-publish` | `flag` | no |  | `deploy`: also publish every port on `127.0.0.1`, for same-host clients such as a reverse proxy whose upstream is loopback. |

## `orca service detail`

Detail for a service instance. `view=status` returns health/diagnostics.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--view` | `status` | no | `status` | Which facet to report. Defaults to `status`. |
| `--service` | `SERVICE` | yes |  | Service provider name, e.g. `audiobookshelf`. |
| `--instance` | `INSTANCE` | yes |  | Instance name, unique within the provider. |
| `--route` | `ROUTES...` | no |  | Reachability routes, repeatable, each `kind:scheme://host[:port]` — e.g. `lan_v4:http://10.0.0.5:8990`, `fqdn:https://sonarr.example.com`, `tailscale_v4:http://100.64.0.5:8990`, `wireguard_v4:http://10.0.0.5:8990`. `kind` is any label (nothing whitelists kinds); the `lan_v4` route's port is the host bind for `workload_spec`, the rest are reach paths. Order is priority (index 0 = primary). |
| `--host` | `HOST` | no | `` | Deploy-target host the instance runs on. |
| `--runtime` | `RUNTIME` | no |  | Runtime the instance runs as (`docker`/`podman`/`lxc`/`vm`). Drives the backup path; absent = the backend's first declared runtime. |
| `--method` | `METHOD` | no |  | Backup method override (`tar`/`pbs`/…). Absent = auto-select (a Proxmox LXC/VM with PBS available routes to `pbs`, else `tar`). |
| `--token` | `TOKEN` | no | `` | API token / credential. |

## `orca service health`

Fleet-wide service health. With no `--service`, probes every REGISTERED INSTANCE concurrently (each under a short timeout) and returns a typed row per instance, projected into the generic `contract::health::Health` enum. A provider with no registered instance reports `unknown` and says so — it is not probed, because there is no address to probe, and a provider nobody registered is not a provider that is down. Register one with `service.instance.create --route`. With `--service`, probes just that named provider using the endpoint given on the call. This is an explicit on-demand aggregate — not a cached poll, and never wired into `service.list`/`containers.list`/`system.list` hot reads.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--service` | `SERVICE` | no |  | Probe only this provider. Omit for the fleet-wide aggregate across every registered backend. |
| `--instance` | `INSTANCE` | no | `` | Instance name for a single-provider probe. |
| `--route` | `ROUTES...` | no |  | Reachability routes for a single-provider probe, repeatable, each `kind:scheme://host[:port]` (see `service.deploy --route`). Probed in priority order until one answers. |
| `--host` | `HOST` | no | `` | Deploy-target host the instance runs on, for a single-provider probe. |
| `--token` | `TOKEN` | no | `` | API token / credential for a single-provider probe. |
| `--timeout-ms` | `TIMEOUT_MS` | no |  | Per-backend probe timeout in milliseconds (clamped to [100, 5000]; default 1000). Bounds the aggregate so one slow backend can't stall it. |

## `orca service instance`

Manage instance

### `orca service instance create`

Register a new service.instance endpoint. Errors if `name` is already taken.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no |  | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--name` | `NAME` | yes |  |  |
| `--host` | `HOST` | yes |  |  |
| `--runtime` | `RUNTIME` | yes |  |  |
| `--method` | `METHOD` | yes |  |  |
| `--route` | `ROUTES...` | no |  | Reachable path(s), tried in order. Repeatable: `--route kind=url` or a JSON object. e.g. `--route lan=http://10.0.0.5:8989`. |

### `orca service instance delete`

Remove a service instance and its typed endpoints.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no |  | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--name` | `NAME` | yes |  | Instance id or `<provider>/<instance>` name. |

### `orca service instance detail`

Show one service instance with its typed endpoints.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--name` | `NAME` | yes |  | Instance id or `<provider>/<instance>` name. |

### `orca service instance endpoint`

Manage endpoint

#### `orca service instance endpoint create`

Add a typed endpoint to a service instance.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no |  | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--instance` | `INSTANCE` | yes |  | Owning instance: id or `<provider>/<instance>`. |
| `--url` | `URL` | yes |  | Base URL: https to any host, or http to a private address or LAN name. No credentials, query, or fragment. |
| `--protocol` | `PROTOCOL` | yes |  | Wire protocol, e.g. `http`, `openai-compatible`, `ollama`. |
| `--tag` | `TAGS...` | no |  | Repeatable. `llm` marks the endpoint as an LLM provider. |
| `--label` | `LABEL` | no |  |  |

#### `orca service instance endpoint delete`

Remove a typed endpoint from a service instance.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no |  | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--id` | `ID` | yes |  |  |

#### `orca service instance endpoint list`

List typed endpoints on service instances.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--instance` | `INSTANCE` | no |  | Only endpoints of this instance (id or `<provider>/<instance>`). |

#### `orca service instance endpoint update`

Update a typed endpoint on a service instance.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no |  | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--id` | `ID` | yes |  |  |
| `--url` | `URL` | no |  |  |
| `--protocol` | `PROTOCOL` | no |  |  |
| `--tag` | `TAGS...` | no |  | Replaces the whole tag set. Repeatable; `tags: []` clears every tag. |
| `--label` | `LABEL` | no |  | Empty string clears the label. |

### `orca service instance list`

List registered service instances with their typed endpoints.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--limit` | `LIMIT` | no |  | Max instances to return this page (clamped to [1, 200]; default 50). |
| `--cursor` | `CURSOR` | no |  | Opaque cursor from a previous page's `nextCursor`. Omit for the first page. |

### `orca service instance update`

Modify an existing service.instance endpoint. PATCH semantics — must already exist.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no |  | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--name` | `NAME` | yes |  |  |
| `--host` | `HOST` | no |  |  |
| `--runtime` | `RUNTIME` | no |  |  |
| `--method` | `METHOD` | no |  |  |
| `--route` | `ROUTES...` | no |  | Replace the reachable-path set. Repeatable: `--route kind=url` or a JSON object. Omit to leave routes unchanged. |
| `--enabled` | `true \| false` | no |  |  |

## `orca service list`

Every service backend registered with this daemon, with the runtimes and lifecycle capabilities each advertises. Empty before any service plugin loads.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--limit` | `LIMIT` | no |  | Max items to return this page (clamped to [1, 200]; default 50). |
| `--cursor` | `CURSOR` | no |  | Opaque cursor from a previous page's `nextCursor`. Omit for the first page. |

## `orca service overview`

Every service instance orca manages and where it runs, counted by runtime and system, with any turned-off service as attention.

## `orca service update`

Update a running service instance. `action=configure` applies a service-specific config payload idempotently; `action=restore` restores the instance from a backup artifact path (`--from`).

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no |  | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--action` | `configure \| restore` | no |  | Which update action to run: `configure` or `restore`. |
| `--service` | `SERVICE` | yes |  | Service provider name, e.g. `audiobookshelf`. |
| `--instance` | `INSTANCE` | yes |  | Instance name, unique within the provider. |
| `--route` | `ROUTES...` | no |  | Reachability routes, repeatable, each `kind:scheme://host[:port]` — e.g. `lan_v4:http://10.0.0.5:8990`, `fqdn:https://sonarr.example.com`, `tailscale_v4:http://100.64.0.5:8990`, `wireguard_v4:http://10.0.0.5:8990`. `kind` is any label (nothing whitelists kinds); the `lan_v4` route's port is the host bind for `workload_spec`, the rest are reach paths. Order is priority (index 0 = primary). |
| `--host` | `HOST` | no | `` | Deploy-target host the instance runs on. |
| `--runtime` | `RUNTIME` | no |  | Runtime the instance runs as (`docker`/`podman`/`lxc`/`vm`). Drives the backup path; absent = the backend's first declared runtime. |
| `--method` | `METHOD` | no |  | Backup method override (`tar`/`pbs`/…). Absent = auto-select (a Proxmox LXC/VM with PBS available routes to `pbs`, else `tar`). |
| `--token` | `TOKEN` | no | `` | API token / credential. |
| `--config` | `CONFIG` | no | `{}` | `configure`: service-specific configuration payload (JSON the backend interprets). Defaults to `{}`. |
| `--from` | `FROM` | no |  | `restore`: path of the backup artifact to restore from. |

## `orca service view`

One service: where it runs, its state, and how many routes it has, by seam. Its addresses are on its routes page.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--service-id` | `SERVICE_ID` | yes |  | The service. |

## Example

```sh
orca service create --service <SERVICE> --instance <INSTANCE>
```
