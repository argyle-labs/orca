# orca CLI reference

Generated from the `orca` command tree by `orca docs generate`. Do not edit by hand.

## Auth

The CLI calls the local daemon. A remote daemon takes `ORCA_DAEMON_URL` and
`ORCA_TOKEN`. `--peer` runs a command on another mesh member under the same
role checks.

## Output

A command prints its result as pretty JSON unless its page says otherwise.
Errors go to stderr with a non-zero exit code.

## Global flags

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `-o, --output` | `table \| json` | no | `table` | How to print the reply. |
| `-h, --help` | `flag` | no |  | Print help (see more with '--help') |
| `-V, --version` | `flag` | no |  | Print version |

## Commands

| Command | Description |
|---|---|
| [`orca accounts`](accounts.md) | Manage accounts |
| [`orca activities`](activities.md) | Manage activities |
| [`orca admin`](admin.md) | Local-only administration: user recovery and the root-only privileged appliers the daemon calls via `sudo -n`. Never exposed over REST/MCP. |
| [`orca alerts`](alerts.md) | Manage alerts |
| [`orca approvals`](approvals.md) | Manage approvals |
| [`orca areas`](areas.md) | Manage areas |
| [`orca automations`](automations.md) | Manage automations |
| [`orca backups`](backups.md) | Manage backups |
| [`orca certs`](certs.md) | Manage certs |
| [`orca ci-runners`](ci-runners.md) | Manage ci-runners |
| [`orca daemon`](daemon.md) | Run the orca daemon (REST, MCP and mesh) in the foreground. |
| [`orca db`](db.md) | Schema migrations generated from the declared tables |
| [`orca dev`](dev.md) | Manage dev |
| [`orca dev-park`](dev-park.md) | Start an in-process dev server that parks the stable daemon on the port and reclaims it on exit. The isolated working-checkout overlay is the `dev` resource. |
| [`orca dev-serve`](dev-serve.md) | Serve a locally built linux binary so fleet members can hot-reload it. |
| [`orca devices`](devices.md) | Manage devices |
| [`orca disk-guard`](disk-guard.md) | Manage disk-guard |
| [`orca docs`](docs.md) | Generate the REST, MCP, CLI and seam references |
| [`orca hardening-policies`](hardening-policies.md) | Manage hardening-policies |
| [`orca hook`](hook.md) | Handlers invoked by agent host hooks (session-start, bash-guard, pii-scan, …) |
| [`orca install`](install.md) | Install orca on this host: binary, PKI, agent hosts and the daemon supervisor |
| [`orca instances`](instances.md) | Manage instances |
| [`orca mcp-serve`](mcp-serve.md) | Start the MCP stdio server exposing orca tools to MCP clients |
| [`orca meshes`](meshes.md) | Manage meshes |
| [`orca models`](models.md) | Manage models |
| [`orca mounts`](mounts.md) | Manage mounts |
| [`orca networks`](networks.md) | Manage networks |
| [`orca openapi`](openapi.md) | Print orca's OpenAPI 3 spec to stdout as raw JSON, with no envelope |
| [`orca plugins`](plugins.md) | Manage plugins |
| [`orca profiles`](profiles.md) | Manage profiles |
| [`orca releases`](releases.md) | Manage releases |
| [`orca routes`](routes.md) | Manage routes |
| [`orca rules`](rules.md) | Manage rules |
| [`orca secret-holders`](secret-holders.md) | Manage secret-holders |
| [`orca secrets`](secrets.md) | Manage secrets |
| [`orca serve`](serve.md) | Start the orca web server (docs + services UI) |
| [`orca sessions`](sessions.md) | Manage sessions |
| [`orca settings`](settings.md) | Manage settings |
| [`orca shares`](shares.md) | Manage shares |
| [`orca signup`](signup.md) | Manage signup |
| [`orca spec`](spec.md) | Maintain the spec/since field baseline |
| [`orca storage`](storage.md) | Manage storage |
| [`orca system`](system.md) | Manage system |
| [`orca systems`](systems.md) | Manage systems |
| [`orca titles`](titles.md) | Manage titles |
| [`orca topology`](topology.md) | Manage topology |
| [`orca uninstall`](uninstall.md) | Uninstall orca from this host, or reap stale orca processes |
| [`orca users`](users.md) | Manage users |
| [`orca views`](views.md) | Print the resource views document or its JSON Schema as raw JSON |
| [`orca workloads`](workloads.md) | Manage workloads |
