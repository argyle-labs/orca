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
| `--peer` | `HOSTNAME` | no |  | Run this command on a remote peer over the mesh. Any tool that isn't marked local-only can be peer-dispatched; the peer enforces the same role checks as a local call. |

## Commands

| Command | Description |
|---|---|
| [`orca account`](account.md) | Manage account |
| [`orca acquire`](acquire.md) | Manage acquire |
| [`orca action`](action.md) | Manage action |
| [`orca activities`](activities.md) | Manage activities |
| [`orca admin`](admin.md) | Local-only administration: user recovery and the root-only privileged appliers the daemon calls via `sudo -n`. Never exposed over REST/MCP. |
| [`orca agent`](agent.md) | Manage agent |
| [`orca agent_hook`](agent_hook.md) | Manage agent_hook |
| [`orca alerts`](alerts.md) | Manage alerts |
| [`orca areas`](areas.md) | Manage areas |
| [`orca auth`](auth.md) | Manage auth |
| [`orca automations`](automations.md) | Manage automations |
| [`orca backup`](backup.md) | Manage backup |
| [`orca change`](change.md) | Manage change |
| [`orca ci`](ci.md) | Manage ci |
| [`orca config`](config.md) | Manage config |
| [`orca container`](container.md) | Manage container |
| [`orca daemon`](daemon.md) | Run the orca daemon (REST, MCP and mesh) in the foreground. |
| [`orca db`](db.md) | Manage db |
| [`orca deploy`](deploy.md) | Manage deploy |
| [`orca dev`](dev.md) | Dev mode. With no subcommand: start an in-process dev server that parks the stable daemon on the port and reclaims on exit. Subcommands manage an ISOLATED working-checkout overlay that runs alongside prod (own home + port), leaving the prod daemon untouched. |
| [`orca dev-serve`](dev-serve.md) | Serve a locally built linux binary so fleet members can hot-reload it. |
| [`orca devices`](devices.md) | Manage devices |
| [`orca disk`](disk.md) | Manage disk |
| [`orca docs`](docs.md) | Generate the REST, MCP, CLI and seam references |
| [`orca files`](files.md) | Manage files |
| [`orca guest`](guest.md) | Manage guest |
| [`orca home`](home.md) | Manage home |
| [`orca hook`](hook.md) | Handlers invoked by agent host hooks (session-start, bash-guard, pii-scan, …) |
| [`orca host`](host.md) | Manage host |
| [`orca identity`](identity.md) | Manage identity |
| [`orca lxc`](lxc.md) | Manage lxc |
| [`orca mcp-serve`](mcp-serve.md) | Start the MCP stdio server exposing orca tools to MCP clients |
| [`orca media`](media.md) | Manage media |
| [`orca mesh`](mesh.md) | Mesh networking — bootstrap, pairing, trust, peer management |
| [`orca models`](models.md) | Manage models |
| [`orca namespace`](namespace.md) | Manage namespace |
| [`orca nav`](nav.md) | Manage nav |
| [`orca network`](network.md) | Manage network |
| [`orca notify`](notify.md) | Manage notify |
| [`orca openapi`](openapi.md) | Print orca's OpenAPI 3 spec to stdout as raw JSON, with no envelope |
| [`orca pki`](pki.md) | Manage pki |
| [`orca plugin`](plugin.md) | Manage plugin |
| [`orca quick`](quick.md) | Manage quick |
| [`orca reclaim`](reclaim.md) | Manage reclaim |
| [`orca release`](release.md) | Manage release |
| [`orca rollout`](rollout.md) | Manage rollout |
| [`orca route`](route.md) | Manage route |
| [`orca rule`](rule.md) | Manage rule |
| [`orca schedule`](schedule.md) | Manage schedule |
| [`orca schema`](schema.md) | Manage schema |
| [`orca secret`](secret.md) | Manage secret |
| [`orca secrets`](secrets.md) | Manage secrets |
| [`orca security`](security.md) | Manage security |
| [`orca serve`](serve.md) | Start the orca web server (docs + services UI) |
| [`orca service`](service.md) | Manage service |
| [`orca sessions`](sessions.md) | Manage sessions |
| [`orca settings`](settings.md) | Manage settings |
| [`orca shares`](shares.md) | Manage shares |
| [`orca spec`](spec.md) | Manage spec |
| [`orca storage`](storage.md) | Manage storage |
| [`orca system`](system.md) | Manage system |
| [`orca titles`](titles.md) | Manage titles |
| [`orca topology`](topology.md) | Manage topology |
| [`orca unit`](unit.md) | Manage unit |
| [`orca update`](update.md) | The single system-update tool. Covers orca binary updates, host identity (hostname/fqdn/addressing), and OS package upgrades. Fires by default — omit every arg to apply the channel-latest update; pass `dryRun`/`--dry-run` for a read-only preview instead. |
| [`orca users`](users.md) | Manage users |
| [`orca web`](web.md) | Manage web |
| [`orca workload`](workload.md) | Manage workload |
| [`orca workloads`](workloads.md) | Manage workloads |
