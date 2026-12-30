# Plugins and placement

This page explains how the config repo decides which plugins are installed on which system, and how each plugin is configured.

Status: Proposal.

## Two declaration sources

1. **A workload brings its own plugin.** A workload file that says `plugin = "immich"` installs the immich plugin on the workload's host. The host's `system.toml` does not list it. See [`immich.toml`](https://github.com/argyle-labs/meerkat/blob/main/cluster-1/node-c/workloads/entry-1/workloads/immich.toml).
2. **A system declares standalone plugins with files.** A file at `plugins/<name>.toml` is the declaration, and the config repo has no inline `[[plugin]]` list. A standalone plugin has no container on that system. Examples: [`entry-1/plugins/onepassword.toml`](https://github.com/argyle-labs/meerkat/blob/main/cluster-1/node-c/workloads/entry-1/plugins/onepassword.toml), [`entry-1/plugins/mikrotik.toml`](https://github.com/argyle-labs/meerkat/blob/main/cluster-1/node-c/workloads/entry-1/plugins/mikrotik.toml), [`nas-vm-1/plugins/nut.toml`](https://github.com/argyle-labs/meerkat/blob/main/cluster-1/node-c/workloads/nas-vm-1/plugins/nut.toml), [`nas-1/plugins/smb.toml`](https://github.com/argyle-labs/meerkat/blob/main/nas-1/plugins/smb.toml), [`workstation-1/plugins/penguin.toml`](https://github.com/argyle-labs/meerkat/blob/main/workstation-1/plugins/penguin.toml), [`workstation-3/plugins/walrus.toml`](https://github.com/argyle-labs/meerkat/blob/main/workstation-3/plugins/walrus.toml).

A system's installed plugins are both sources combined. Some plugins come from roles: `docker-host` brings docker, and the UI plugin comes from `[system.orca.ui]`. A cluster's `plugins/` folder installs on the members listed in `run_on`.

Declaring a plugin standalone exposes it on that system only. For example, a `prowlarr.toml` on entry-1 installs the prowlarr plugin there, while the prowlarr container stays on docker-host-1.

A plugin file sits only under the system its service runs on.

## Managed things name their manager

Anything a plugin manages names its manager with `managed_by`. Access points and switches name the workload that runs their controller plugin, `managed_by = { workload = "<controller>" }`, never a bare system ([network-gear.md](network-gear.md)).

## Plugin file shape

A plugin file has `[plugin]` (name, optional `channel`, `auto_update`, `version`, `source` or `repo`) and `[config]`. A workload carries its plugin's config as `[plugin.config]`. Each plugin's config is typed by the settings schema in that plugin's manifest ([systems-and-workloads.md](systems-and-workloads.md#plugin-settings-schema)), and lint checks it like a core file. Config holds only required settings and real overrides, never values that restate a default. Everything a plugin manages is declared there, and orca reconciles it: adds, updates and removes until the live state matches. adguard's blocklists, allowlists and upstreams are a full example in [`adguard.toml`](https://github.com/argyle-labs/meerkat/blob/main/cluster-1/node-b/workloads/adguard.toml).

## Endpoints

A plugin's endpoints come from routes, never from hand-written URLs or ports. An endpoint names what it reaches:

- `endpoints = { workload = "<name>" }`: the workload's route
- `endpoints = { system = "<name>" }`: the system's route
- `endpoints = { members = true }`: every member of the cluster the plugin is declared on, as in a cluster `plugins/` file

orca derives the FQDN, address and port from the route and the plugin manifest.

## Generated proxy routes and DNS records

Reverse-proxy routes and DNS records are generated from workloads, never listed. Each workload's FQDN comes from its name, or from a pinned `fqdn` on a route. Its upstream comes from the port its plugin manifest serves, plus its resolved address. A system's FQDN resolves to its lan address, and a proxied workload's FQDN resolves to the proxy's address. The proxy plugin and the DNS plugins (the DNS filter, the gateway's resolver) reconcile those generated entries.

Their `[plugin.config]` holds only proxy-wide settings (TLS issuer, DNS-01 provider, timeouts) and true extras for things outside the fleet.

## Where a plugin comes from

A plugin's source has three levels:

1. **`name` alone** resolves through the fleet's `[[source]]` list in order, with fallback ([fleet.md](fleet.md#release-sources)).
2. **`source = "<name>"`** pins one declared source, found by name.
3. **`repo = { source, path, private?, credential? }`** pins an exact repo.

`source` and `repo` are mutually exclusive.

### Repo

A plugin or app can pin the exact repo its releases come from:

```toml
repo = { source = "gitea", path = "owner/repo", private = true, credential = { source = "local", path = "bootstrap/gitea/deploy-token" } }
```

- `source` is a declared `[[source]]` in `fleet.toml`: gitea, github, gitlab, or any forge the forge seam supports.
- `path` is `owner/repo`.
- `private = true` marks a repo that needs authentication. It uses the repo's own `credential` (for example, a read-only deploy token scoped to that repo), or else its source's `token`. A public repo needs neither.
Releases are signature-verified either way.

## Updates

Each plugin file may set `channel = "stable"` or `"beta"`. When it is omitted, the channel is `stable`. A plugin's channel is its own and independent of the fleet's orca release channel. `auto_update` and an optional `version` pin apply within that channel. `[system.orca]` can override the orca channel and `auto_update` for that system. `auto_update` is one of:
- `true`
- `false`
- `"patch"`: only x.y.Z updates
- `"minor"`

orca shows any update that is not auto-applied as an available update, with a plan to approve.

## The UI plugin

`[system.orca.ui]` is on wherever orca is installed. `plugin` picks the UI plugin and defaults to `peacock`. `enabled = false` turns the UI off. `route` serves it at a named address. orca installs the UI plugin itself, so it never has a `plugins/` file.

## Lint rules

- A plugin declared both by a workload and by a `plugins/` file on the same system is rejected.
- Every plugin is in the catalog, fits the system's kind and roles, and runs on a system with orca.
- Every plugin's `[plugin.config]` is typed by that plugin's schema and linted. Nothing a plugin manages is configured outside the config repo.
- A hand-written proxy route or DNS record whose host matches a fleet workload's or system's generated FQDN fails.
- The chosen UI plugin is in the catalog and provides a UI.
- The channel exists on every release source the plugin uses.
- `source` and `repo` are not both set. A pinned `source` is declared.
- `repo.source` is declared. A `private` repo resolves a credential, its own or its source's, and lint fails when neither exists. Stage 2 confirms the credential can read the repo's releases, and reports a repo that answers 401 or 404 without one as "private — needs credential".
