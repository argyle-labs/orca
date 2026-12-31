# `orca rollout`

Manage rollout

## `orca rollout control`

Pause, resume, skip or force a roll plan. `pause` stops after the system in flight; `resume` continues in maintenance windows and retries the failed systems of a halted ring; `skip` abandons the release; `force` rolls the next ring now, ignoring windows, and needs `confirm`. Changes the recorded plan only; the controller acts on it within a minute. `dryRun` checks the action without changing anything.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no |  | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `<ID>` | `ID` | yes |  | The plan id, from `rollout list`. |
| `--action` | `pause \| resume \| skip \| force` | no | `pause` | What to do to the plan. |
| `--confirm` | `flag` | no |  | Confirm a `force`. Without it, `force` only describes what it would do and changes nothing. |

## `orca rollout detail`

One roll plan in full: the verified release, the policy revision it came from, every ring and target with its status, and every held system with the reason. Read-only.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `<ID>` | `ID` | yes |  | The plan id, from `rollout list`. |

## `orca rollout list`

List recorded roll plans with their progress, and what the controller last saw on each release feed it watches. `--scope history` lists finished plans. Read-only; answers from the controller's records.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--scope` | `active \| history \| all` | no | `active` | Active plans (default), finished ones, or all. |
| `--limit` | `LIMIT` | no |  | Most plans to return, newest first (default 50, at most 500). |
| `--cursor` | `CURSOR` | no |  | Opaque cursor from a previous page's `nextCursor`. Omit for the first page. |

## `orca rollout overview`

Every rollout plan and watched release, counted by state, with halted rollouts as attention.

## `orca rollout policy`

Manage policy

### `orca rollout policy apply`

Validate and apply the fleet update policy at the config repo commit this system last applied (`config/_fleet/rollout.toml`, read from that commit, never the unapplied head or a working tree), on the controller it names. The commit that last changed the document must carry `admin` authority. Every problem in the document is reported at once and nothing is applied unless it is all valid. Returns the revision and what changes; pass that revision back as `--revision` to apply exactly what was reviewed. The applying operator's authority is what automatic rolls act with, so re-applying an unchanged document renews it. Other systems holding a policy for a different controller drop it. `dryRun` validates and diffs without applying.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no |  | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--revision` | `REVISION` | no |  | The sha256 revision that was reviewed (from a dry run). When given, the apply is refused unless the committed document is exactly that revision. |

### `orca rollout policy detail`

Show the applied fleet update policy: the meerkat document, its revision, who applied it, and what it means for every system (update mode, channel, ring, UTC maintenance window). Read-only.

### `orca rollout policy retire`

Drop this system's rollout policy unless it names `controller`. Sent by `rollout.policy.apply` to every other system when a controller is named, so a former controller stops rolling.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no |  | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--controller` | `CONTROLLER` | yes |  | The id of the system that is now the controller. |

## Example

```sh
orca rollout control <ID>
```
