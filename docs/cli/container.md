# `orca container`

Manage container

## `orca container create`

Run a one-shot command inside a container/CT and return its captured output (`action=exec`). Routes to the owning runtime adapter (`docker exec` / `pct exec`). The building block for operator shells and the migration engine's in-guest steps.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no |  | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--action` | `exec` | no |  | Which create action to run. `exec` is currently the only one. |
| `--id` | `ID` | yes |  | Container / CT id (docker id-or-name, lxc vmid). |
| `--cmd` | `CMD...` | no |  | Command + args to run inside the container, e.g. `--cmd sh --cmd -c --cmd "echo hi"`. The first element is the program. |
| `--runtime` | `RUNTIME` | no |  | Which runtime owns the container. Optional when only one runtime is present on the host. |
| `--stdin` | `STDIN` | no |  | Optional data fed to the command's standard input. |

## `orca container detail`

Detail for a container. `view=logs` tails the container's logs, routing to the owning runtime adapter (docker via the engine API, lxc via the CT's own journal over `pct exec`). `remote_ok` is the default, so this works across the mesh through `mesh/exec`.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--view` | `logs` | no | `logs` | Which facet to report. Defaults to `logs`. |
| `--id` | `ID` | yes |  | Container / CT id (docker id-or-name, lxc vmid). |
| `--runtime` | `RUNTIME` | no |  | Which runtime owns the container. Optional when only one runtime is present on the host. |
| `--tail` | `TAIL` | no |  | Maximum number of recent log lines to return (default 200). |
| `--system` | `SYSTEM` | no |  | The system this container lives on, by id or display name. Optional: orca finds the owner itself when this is omitted. Pass it to skip the search, or to disambiguate an id that exists on more than one system. |

## `orca container list`

List containers across every registered adapter on this host. When the adapter registry is empty (no host bootstrap ran, no adapters wired in tests), [`adapters::builtin_adapters`] is consulted as a fallback so the tool is useful straight out of the box.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--runtime` | `RUNTIME` | no |  | Restrict to one runtime. When unset, every detected runtime on this host contributes rows. |
| `--all` | `true \| false` | no |  | Include stopped / exited / dead containers in addition to running. Defaults to true — the reconciler's whole point is acting on non-running rows. |
| `--limit` | `LIMIT` | no |  | Max items to return this page (clamped to [1, 200]; default 50). |
| `--cursor` | `CURSOR` | no |  | Opaque cursor from a previous page's `nextCursor`. Omit for the first page. |
| `--system` | `SYSTEM` | no |  | Report the containers belonging to ONE system, by its id (the stable machine id) or its display name. Omit for this system. |
| `--all-systems` | `true \| false` | no |  | Report containers across EVERY system in the mesh. Each row already carries the system it lives on. |

## `orca container update`

Drive a container-lifecycle imperative. `reconcile`/`reconcile_dry` run a (real / plan-only) reconcile pass across every registered adapter; `unhold` clears a `Held` breaker record; `unwedge` manually triggers recovery for a wedged container — routing through the same free fns the auto-recovery loop uses (one handler, many skins, [[feedback-cli-api-mcp-one-path]]).

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no |  | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--action` | `reconcile \| reconcile-dry \| unhold \| unwedge` | no |  | Which update action to run. |
| `--runtime` | `RUNTIME` | no |  | Runtime kind (`docker`, `lxc`, `podman`, `nspawn`). For reconcile it filters adapters (omit = all); for unhold/unwedge it is required and names the target record. |
| `--host` | `HOST` | no |  | Host the container lives on. Required for `unhold`/`unwedge`. |
| `--container-id` | `CONTAINER_ID` | no |  | Runtime-native container id (docker id, lxc vmid as a string). Required for `unhold`/`unwedge`. |

## Example

```sh
orca container create --id <ID>
```
