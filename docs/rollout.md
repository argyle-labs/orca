# Automatic rollout

orca deploys its own releases, and plugin releases, to the fleet. The policy
that governs it lives in meerkat, the git repo that defines the deployment. The
controller pulls: it watches the release feeds, and CI holds no fleet
credentials.

## The policy document

The policy is `config/_fleet/rollout.toml` in the meerkat checkout. Systems are
named by id (`orca system list` shows each one). Every field is typed, unknown
fields are rejected, and all times are UTC.

```toml
controller = "0190f3a2-0000-7000-8000-000000000001"

[defaults]
update = "manual"
channel = "stable"
window = "nightly"
soakMinutes = 10

[[window]]
name = "nightly"
days = ["mon", "tue", "wed", "thu", "fri", "sat", "sun"]
start = "09:00"
end = "13:00"

[canary]
systems = ["0190f3a2-0000-7000-8000-000000000002"]
soakMinutes = 60

[[ring]]
name = "servers"
systems = ["0190f3a2-0000-7000-8000-000000000003"]

[[system]]
id = "0190f3a2-0000-7000-8000-000000000004"
update = "protected"

[[plugin]]
name = "caddy"
systems = ["0190f3a2-0000-7000-8000-000000000003"]
channel = "beta"
update = "auto"
```

| Field | Meaning |
|---|---|
| `controller` | The system that watches releases and drives every roll. It always rolls last, on its own, after every other ring. |
| `defaults.update` | `manual` (the default) plans and notifies but never applies. `auto` applies by itself. `protected` means orca never applies anything, not even on `force`. |
| `defaults.channel` | `stable` (the default): the newest release not flagged prerelease that has assets. `beta`: the newest release of either kind that has assets. |
| `defaults.window` | The window for systems whose ring and entry set none, including the `fleet` ring. |
| `defaults.soakMinutes` | How long a finished ring must stay healthy before the next ring starts. Defaults to 10. |
| `[[window]]` | A recurring UTC window in which updates may apply. Times are 24-hour `HH:MM`. An `end` earlier than `start` runs past midnight into the next day. |
| `[canary]` | The ring rolled first. It may set its own `window` and `soakMinutes`. |
| `[[ring]]` | Further rings, rolled in the order written, each with an optional `window` and `soakMinutes`. A system belongs to at most one ring. Named systems in no ring roll last, as the `fleet` ring. |
| `[[system]]` | Per-system overrides of `update`, `channel` and `window`. A system window takes precedence over its ring's window, which takes precedence over `defaults.window`. |
| `[[plugin]]` | A registry plugin, the systems it runs on, and its own `channel` and `update`. A plugin updates a system automatically only when both are `auto`. |

Rules the validator enforces:

- Only systems the policy names (in a ring, the canary, or a `[[system]]`
  entry) can update automatically. Every other system stays `manual`, whatever
  `defaults.update` says.
- An automatic system must have a window, from its entry, its ring, or
  `defaults.window`.
- `canary`, `fleet` and `controller` are reserved ring names.

Mark the gateway, DNS, and anything else whose loss would cut the management
path `update = "protected"`.

## Validating and applying

`orca config source diff` validates every fleet document committed at the config repo's head,
including this one, alongside the per-host rows. Every problem, type errors
included, is listed at once.

`orca rollout policy apply` applies the document at the config repo commit this
system last applied (read from that commit, never the unapplied head or a working
tree) on the controller it names, and is refused anywhere else. The commit that
last changed the document, along the first-parent history, must carry `admin`
authority: a bound signer's, an approval of that commit, or an unsigned commit when
`allowUnsigned` is set. It needs an admin, and automatic rolls act with the
applying operator's authority.

- `--dry-run` validates and returns the revision and what would change.
- `--revision <sha256>` applies only if the document is still the revision that
  was reviewed.
- Re-applying an unchanged document renews the authority.
- Applying asks every other system to drop a policy that names a different
  controller, so only one controller rolls.

`orca rollout policy detail` shows the applied document, its revision, and the
resolved mode, channel, ring and window of every system.

## Watching releases

Only the controller named in the policy watches. It acts as the operator who
applied the policy, and it confirms that this system is still the named
controller and that the operator is still an admin before every system it
updates. If either stops being true, rolling stops and orca notifies once.
Re-applying the policy restores the authority, and the roll carries on.

## Releases and channels

Release tags are plain `vX.Y.Z`; the release scripts refuse any other tag by
name. The forge's prerelease flag is the channel:

1. A merge to `main` replaces every unpublished draft with a draft prerelease
   tagged with the workspace version from `Cargo.toml`. If that version is
   already released, CI first commits `chore: version X.Y.Z` (the next release
   version) to `main`.
   Drafts have no assets and are never resolved.
2. Publishing the draft builds it once and attaches the assets. It is now on
   `beta`.
3. `orca release promote --version X.Y.Z [--plugins a,b]` clears the
   prerelease flag on orca's release and on the same version of each named
   plugin, through the registered `release_host` seam (the forge plugin). Run
   it with `dryRun` first: the plan lists each release and refuses drafts and
   releases without assets. Promotion is a release edit, so nothing rebuilds;
   `stable` gets the assets `beta` already ran.
4. A release that is never promoted stays on `beta` and is passed by the next.

Releases tagged `vX.Y.Z-rc.N` before this scheme still resolve on `beta`, and
never on `stable`.

Every ten minutes the controller checks, for each channel in use, the newest
orca release on the configured release source and the newest release of each
policy plugin in the plugin registry. A new release is verified before anything
is planned. For every target build in the release:

- the binary's sha256 must match its `.sha256`;
- its `.minisig` must verify against the trusted argyle-labs key, for this
  artifact (`artifact=orca`, or `plugin=<name>`) and this version.

For plugins, the `orca-plugin-toolkit` version is also read from the plugin's
`Cargo.lock` at the release tag.

The verified digests are recorded in the plan, and every update is pinned to
them. A system's `system.update` or `plugin.update` refuses any downloaded
bytes that match none of them, whether it fetched directly or through a peer.

A release that is not fully signed is still recorded, but every system in it is
held as `unsigned`: nothing rolls automatically. A release that fails
verification is remembered as rejected and never downloaded again. A release
that could not be fetched is retried with a growing backoff. Feed problems are
notified once, and again only when they change or a day has passed.

## Roll plans

A verified release becomes a recorded plan for one channel and one policy
revision. The controller probes every system in scope for its current version,
then places each one:

- **targets** go into their ring, in policy order: the canary, the named rings,
  `fleet`, then the controller on its own as `controller`. Each target records
  the version it ran, which is its rollback target, and its UTC window.
- **held** systems are listed with a reason:
  - `manual`: the policy does not roll it automatically.
  - `protected`: orca never touches it.
  - `already_current`: it runs this release or a newer one.
  - `not_in_fleet`: the policy names a system the roster does not know.
  - `unreachable`: it did not answer. The watcher retries it, and adds it to
    the plan once it answers.
  - `incompatible`: the plugin was built on a toolkit from another `0.x`
    series, or newer than the orca the system runs.
  - `unsigned`: the release is not fully signed.

A plan whose systems are all held is complete on arrival; orca still records it
and notifies. A newer release, or a new policy revision, supersedes a scheduled
or paused plan that has not started rolling. A plan that has started keeps
going, but each system is checked against the current policy before it is
updated.

`orca rollout list` shows active plans, and `--scope history` shows finished
ones; pages come from `nextCursor`. The output also shows what each release feed
last showed. `orca rollout detail <id>` shows one plan in full, with its audit.
Both read the controller's records and never call the network. The 200 most
recent finished plans and their audit are kept.

## Rolling

Every minute the controller looks for work. It holds the fleet lock while it
rolls, so a manual `orca system update` on the controller and an automatic roll
never overlap. The lock is renewed before every system.

1. A system left `applying` is recovered first, whatever the plan's state, for
   example after the controller restarted mid-roll. A remote system gets the
   full health gate with its longer recovery window; a slow restart is not a
   failure. The controller checks its own version. A pause is kept.
2. Daemon plans go before plugin plans. A plugin plan waits only while an orca
   plan is rolling or has a system it could roll now.
3. The first plan with work rolls its current ring. A ring starts only after the
   previous ring finished and soaked for `soakMinutes`. Before each system,
   orca checks:
   - its window is open (UTC);
   - the current policy still has it on `auto`, otherwise it is `withdrawn`;
   - it does not already run the release or newer, otherwise it is
     `withdrawn`. orca never downgrades.
4. Each system is pinned to the verified version and digests, then
   health-gated. The gate requires the system to report exactly that version on
   two consecutive probes; a reply that only says "no update available" does
   not count. A plugin must also be `loaded`. A ring stops at the ring boundary
   and at the first failure.
5. A failure restores the previous version where it is still published, and
   health-gates the restore. The system is then `rolled_back`, or
   `rollback_failed` when the restore did not work. The plan halts and orca
   notifies; nothing more rolls until an operator acts. A paused plan stays
   paused and records why. The controller is never re-applied by recovery, and
   a restart that cannot be spawned counts as a failed apply.
6. When every ring is done the plan completes and orca notifies.

The roll goes through the same core seam (`system_lifecycle::target_roll`) the
manual fleet roll's health gate uses. It only updates the orca daemon and
plugins: it never reboots or powers off a system, and never applies OS
packages.

Every step is audited with the release, the policy revision, the acting
operator and the per-system result.

## Controls

`orca rollout control <id> --action <pause|resume|skip|force>` needs an admin.

| Action | Allowed from | Effect |
|---|---|---|
| `pause` | scheduled, rolling, halted | Stops after the system in flight. |
| `resume` | paused, halted | Continues in maintenance windows and retries the failed systems of the current ring. |
| `skip` | any active state | Abandons the release. Terminal. |
| `force` | scheduled, paused, halted | Rolls the current ring now, ignoring its window and soak. Without `--confirm` it only describes what it would do. It never touches `manual` or `protected` systems. |

A control changes the recorded plan only; the controller acts on it within a
minute. `--dry-run` checks that the action is allowed without changing anything.
Their REST and MCP tools are retired; see
[`dev/api-cutover-gaps/config.md`](dev/api-cutover-gaps/config.md).

To stop everything automatic, set the systems to `manual` (or
`defaults.update = "manual"`) and re-apply. Every system is checked against the
current policy right before it is updated, so this takes effect at once, even
mid-roll.

## Known limit

The fleet lock is a file on the controller. It keeps two rolls driven from the
controller apart, and only the named controller rolls automatically. A manual
`orca system update` started on another system is not excluded by it, because
the mesh has no fleet-wide lease yet.

## Enabling it on the fleet

1. Store the release signing key: put the argyle-labs minisign secret key in
   the orca repository's Gitea Actions secret `ORCA_RELEASE_SIGNING_KEY` (the
   key plugins already sign with, `plugin.release.signing_key` in meerkat's
   `[ci]` secrets). Releases published after that are signed; earlier ones are
   held as `unsigned`.
2. Find the system ids: `orca system list`.
3. Commit `config/_fleet/rollout.toml` to the config repo:
   - name the controller;
   - mark the gateway, DNS and the mesh anchor `update = "protected"`;
   - keep `defaults.update = "manual"` until the rings are as wanted.
4. Check it: `orca config source diff` lists any problem under
   `fleetDocuments`.
5. Let the controller apply that commit: `orca config source status` shows it
   as `appliedCommit`.
6. On the controller, as an admin, run
   `orca rollout policy apply --dry-run`. Review the changes,
   then apply with `--revision <sha256>` from the dry run.
7. Confirm with `orca rollout policy detail`.
8. Within ten minutes `orca rollout list` shows the release feeds and any plan.
   Check it with `orca rollout detail <id>`, then switch the canary to `auto`
   and re-apply, and later the other rings.
