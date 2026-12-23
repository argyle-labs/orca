# Automatic rollout

orca deploys its own releases, and plugin releases, to the fleet. The policy
that governs it lives in meerkat, the git repo that defines the deployment. The
controller pulls: it watches the release feeds, and CI holds no fleet
credentials.

## The policy document

The policy is `config/_fleet/rollout.toml` in the meerkat checkout. Systems are
named by id (`orca system list` shows each one). Every field is typed and
unknown fields are rejected.

```toml
controller = "0190f3a2-0000-7000-8000-000000000001"

[defaults]
update = "manual"
channel = "stable"

[[window]]
name = "nightly"
days = ["mon", "tue", "wed", "thu", "fri", "sat", "sun"]
start = "09:00"
end = "13:00"

[canary]
systems = ["0190f3a2-0000-7000-8000-000000000002"]

[[ring]]
name = "servers"
systems = [
  "0190f3a2-0000-7000-8000-000000000003",
  "0190f3a2-0000-7000-8000-000000000001",
]
window = "nightly"

[[system]]
id = "0190f3a2-0000-7000-8000-000000000004"
update = "manual"

[[plugin]]
name = "caddy"
systems = ["0190f3a2-0000-7000-8000-000000000003"]
channel = "rc"
update = "auto"
```

| Field | Meaning |
|---|---|
| `controller` | The system that watches releases and drives every roll. |
| `defaults.update` | `auto` applies releases by itself; `manual` plans and notifies but never applies. Defaults to `manual`. |
| `defaults.channel` | `stable`, or `rc` (also written `beta`) for release candidates. Defaults to `stable`. |
| `[[window]]` | A recurring window in which updates may apply. Times are UTC, 24-hour `HH:MM`. An `end` earlier than `start` runs past midnight into the next day. |
| `[canary]` | The ring rolled first. |
| `[[ring]]` | Further rings, rolled in the order written. A system belongs to at most one ring. Systems in no ring roll last, as the `fleet` ring. |
| `[[system]]` | Per-system overrides of `update`, `channel` and `window`. A system window takes precedence over its ring's window. |
| `[[plugin]]` | A registry plugin, the systems it runs on, and its own `channel` and `update`. A plugin auto-updates on a system only when both the plugin and the system are `auto`. |

Set the gateway, and anything whose loss would cut the management path, to
`update = "manual"`. orca never acts on a manual system by itself.

## Validating and applying

`orca config source diff --repo <checkout>` validates every fleet document,
including this one, alongside the per-host rows. Every problem is listed at
once.

`orca rollout policy apply --repo <checkout>` applies the document. It needs an
admin, and automatic rolls act with the applying operator's authority. With
`--dry-run` it validates without applying. `orca rollout policy detail` shows
the applied document, its revision, and the resolved mode, channel, ring and
window of every system.
