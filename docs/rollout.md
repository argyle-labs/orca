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
| `defaults.channel` | `stable` (the default), or `beta` for release candidates (`-rc.N` tags). |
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

`orca config source diff --repo <checkout>` validates every fleet document,
including this one, alongside the per-host rows. Every problem, type errors
included, is listed at once.

`orca rollout policy apply --repo <checkout>` applies the document on the
controller it names, and is refused anywhere else. It needs an admin, and
automatic rolls act with the applying operator's authority.

- `--dry-run` validates and returns the revision and what would change.
- `--revision <sha256>` applies only if the document is still the revision that
  was reviewed.
- Re-applying an unchanged document renews the authority.
- Applying asks every other system to drop a policy that names a different
  controller, so only one controller rolls.

`orca rollout policy detail` shows the applied document, its revision, and the
resolved mode, channel, ring and window of every system.
