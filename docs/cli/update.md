# `orca update`

The single system-update tool. Covers orca binary updates, host identity (hostname/fqdn/addressing), and OS package upgrades. Fires by default — omit every arg to apply the channel-latest update; pass `dryRun`/`--dry-run` for a read-only preview instead.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no |  | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--id` | `ID` | no |  | The system to update. Omit to update them ALL — every joined system's daemon, then every installed plugin on every one. Pass a system id to update exactly that one; orca resolves it and routes there itself, so this names the RESOURCE and is never a host selector (#647). |
| `--fleet-option` | `prerelease \| break-lock \| daemons-only...` | no |  | Fleet scope only: roll modifiers. Repeat the flag to combine them. |
| `--channel` | `CHANNEL` | no |  | Switch update channel: stable \| beta. On change, applies latest on the new channel. (For local hot-reload dev builds use `orca dev enable` — that is a separate mechanism, not an update channel.) |
| `--dev-source` | `DEV_SOURCE` | no |  | Set the dev-source URL (orca fetches binaries from there instead of GitHub). |
| `--release-source` | `RELEASE_SOURCE` | no |  | Set the release SOURCE the daemon lists + downloads updates from — for both the daemon self-update AND plugin installs (which derive their host from this same override). Pass a repo API base URL — GitHub `https://api.github.com/repos/<org>/<repo>` or a Gitea `http(s)://<host>/api/v1/repos/<org>/<repo>` — to pull from the canonical Gitea origin instead of the GitHub mirror (kills mirror-sync lag; every daemon can reach the Gitea origin, and its release reads are public). `http://` is allowed for an internal Gitea over the trusted LAN/mesh. The literal `github` (or `default`) clears the override back to the compiled-in GitHub default. Distinct from `dev_source` (hot-reload dev binaries) — this selects the RELEASE origin. Setting it only records the source: the call applies no update, so run a separate `system.update` to roll. |
| `--plugin-signatures` | `PLUGIN_SIGNATURES` | no |  | Set the fleet plugin signature policy: `enforce` refuses a plugin release published without a `.minisig`; `warn` (the default) installs it with a warning, untrusted for privileged ops. A signature that does not verify is refused under both. |
| `--versions-page` | `VERSIONS_PAGE` | no |  | Zero-based page of the version list to return in `available_versions`. The list is channel-scoped and ordered most-recent-first; page 0 is the newest `versions_per_page` releases. `versions_total` reports the full count so callers can drive a pager. Omit → page 0. |
| `--versions-per-page` | `VERSIONS_PER_PAGE` | no |  | Page size for the version list (default 20, capped at 100 — the GitHub listing window). Omit → 20. |
| `--view` | `channels` | no |  | `channels` returns only the set of selectable channels (in `channels`) plus the host's current channel/version — skips the GitHub version listing entirely. Cheap, cacheable, no network. Ignored if a mutating arg is also present. |
| `--hostname` | `HOSTNAME` | no |  | Change this host's OS hostname. Also updates `host.display_name` setting. |
| `--fqdn` | `FQDN` | no |  | Set the host's FQDN setting (no DNS write — UI/peer-display only). |
| `--local-login` | `true \| false` | no |  | Toggle local (loopback) operator login on THIS host. `true` (default when unset) accepts `orca sessions create`/MCP/REST login over loopback; `false` refuses it so only browser/remote signin remains. Per-instance security control — disabling it on a host with no browser signin path can lock you out, so re-enable requires an existing session. |
| `--lan-v4` | `LAN_V4` | no |  | Manual LAN IPv4 override. |
| `--lan-v6` | `LAN_V6` | no |  | Manual LAN IPv6 override. |
| `--tailscale-v4` | `TAILSCALE_V4` | no |  | Manual Tailscale IPv4 override. |
| `--tailscale-v6` | `TAILSCALE_V6` | no |  | Manual Tailscale IPv6 override. |
| `--host-action` | `os-packages \| refresh-host \| clear-dev-source...` | no |  | THIS-system maintenance actions to run. Repeat the flag to combine them. |
| `--daemon` | `DAEMON` | no |  | Daemon action: "stop" (SIGTERM), "park" (SIGUSR1, release port), or "reclaim" (SIGUSR2, take port back). Was the `system.daemon.{stop,park,reclaim}` family. |
| `--action` | `enable-cap \| disable-cap \| recheck-cap \| set-retention` | no |  | Discrete update action. Omit for the default binary/host update flow. `enable_cap` / `disable_cap` / `recheck_cap` drive the per-host capability registry (was `system.capability_{enable,disable,recheck}`); `set_retention` writes retention knobs (was `system.retention_set`). |
| `--name` | `NAME` | no |  | Capability provider name for `enable_cap` / `disable_cap` / `recheck_cap` (e.g. `docker`, `proxmox`). |
| `--reason` | `REASON` | no |  | Operator-visible reason for `disable_cap`. |
| `--retention-peer` | `PEER` | no |  | Peer id to scope this knob to. Omit to write the global default. The CLI long is `--retention-peer` to avoid colliding with the global `--peer` mesh-dispatch flag (#455); the serde/MCP field stays `peer`. |
| `--days` | `DAYS` | no |  | Age cap in days. Pass to set, omit to leave unchanged. |
| `--max-mb` | `MAX_MB` | no |  | Size cap in megabytes. Pass to set, omit to leave unchanged. |
| `--max-rows` | `MAX_ROWS` | no |  | Row count cap. Pass to set, omit to leave unchanged. |
| `--scheduler-runs-per-job` | `SCHEDULER_RUNS_PER_JOB` | no |  | Instance-global: rows kept per job in `scheduler_runs`. Only valid on the global view (omit `peer`); must be positive. Omit to leave unchanged. |
| `--session-events-days` | `SESSION_EVENTS_DAYS` | no |  | Instance-global: `session_events` retention window in days. Only valid on the global view (omit `peer`). Omit to leave unchanged. |
| `--unset` | `flag` | no | `false` | When true, REMOVE any override and fall back to the global / built-in default. Mutually exclusive with the value args. |

## Example

```sh
orca update
```
