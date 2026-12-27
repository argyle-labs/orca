# Quick view

`quick.view` (CLI `orca quick view`, REST `/api/v1/quick.view`, MCP the same
tool) answers a compact panel that a thin client, such as a menu-bar app,
renders with no per-feature code. It answers from a cache that a background
task refreshes every 15 seconds; a request does no network I/O. Until the first
refresh lands, `refreshedAt` is absent and only the apps and mesh sections
appear.

## Shape

`QuickView` has `attentionCount`, `highest` (the worst item status) and ordered
`sections`. A section has a `key`, a `title`, section-level `offers` (shown in
its header) and `items`. An item has a `key`,
`label`, `subtitle`, `icon` (`attention`, `system`, `app`, `mesh`, `plugin`,
`update`),
`status` (`ok`, `warn`, `critical`, `unknown`), an optional `badge` and `offers`.

An offer is an `AllowedAction`. Its `opens.kind` is one of:

* `open_url`: open `url` in a browser;
* `copy`: copy `value` to the clipboard;
* `plan`: run a fix through `action.plan` then `plan.apply`; the plan carries
  any typed confirmation phrase;
* `link`: navigate to a destination in the full UI;
* `setting`: a choice. Render it as a toggle (two `choices`) or a picker. It
  carries the setting `name`, the `current` value, an optional `window`, the
  `choices` (`value` + `label`) and an optional `pending` change (`value`,
  `label`, `url`). To change it, call `setting.plan {name, value}` and run the
  answered plan with `plan.apply`. When `available` is false, show the current
  value and the `reason` instead of letting the person change it. While
  `pending` is present, show its `label` and link its `url`.

`intent: destructive` marks a destructive offer. `available: false` with a
`reason` marks one the caller cannot run.

## Sections

1. **Needs attention** (admins): every pending action item, a config commit
   held for approval, and every member whose disk is low ("Disk low on mint:
   34 GB free") with a "Free up space…" `plan` offer for `disk.cleanup` on that
   member. `attentionCount` is the number of these items.
2. **Updates** (admins): one item per update target, with its status, the
   number of systems it affects as the badge, and offers:
   * **Update now…**: a plan of `quick.update.apply` for that target;
   * **Skip this version**: a plan of `quick.update.skip`;
   * **Release notes**: `open_url`.

   Targets come from what orca already knows: orca versions from `system.list`
   (grouped by current and latest version), plugin versions from a
   `plugin.update` dry run per installed plugin, the mode from
   `rollout.policy.detail`, and items plugins add through a
   `<plugin>.updates.list` tool (for example container images with a newer
   digest). The section header offers **Update all…**, one plan of
   `quick.update.apply` covering every orca and plugin target listed, and the
   **Automatic updates** `setting` offer `updates.auto` (see below). Clients
   never call `quick.update.*` directly; they run these offers through
   plan/apply.
3. **Systems** (admins): every mesh member with its health and best address
   (a name before a LAN address before a tailnet address). Offers: open its UI,
   copy the address, copy an `ssh` command, wake a sleeping or unreachable
   member (`system.power.wake`, through plan/apply), and sleep this host
   (`system.power.sleep`).
4. **Apps**: services with a web route, with their best URL. Admins see every
   service; others see the services they hold an account on.
5. **Mesh**: this mesh's name and the endpoint in use, with offers to open the
   full UI, copy the address and (admins) invite or pair a device.

## Plugin sections

A plugin adds a section by exposing a tool named `<plugin>.quick.contribute`
that answers a `QuickContribution`: a `key`, a `title` and up to 50 items. Each
item may name the least `role` that sees it. Each offer is a request; core mints
the offer:

* `open_url` is kept only for `http` and `https` URLs;
* `copy` and `navigate` pass through;
* `run_plan` names a verb and its arguments and becomes a `plan` offer only
  when that verb plans before it runs and the caller may run it.

## Update verbs

* `quick.update.apply --target orca@<version> --target plugin/<name>@<version>`
  (admin, plan first): runs `system.update` for an orca target, which rolls
  every system, and `plugin.update --execute` for a plugin target on this
  system. Each runs with the caller's own role checks.
* `quick.update.skip --target <target>@<version>` (admin, plan first): stops
  offering that version; a newer one is offered again.

## Settings

`setting.plan {name, value}` (CLI `orca setting plan --name --value`, REST
`/api/v1/setting.plan`, MCP the same tool) plans a change to a setting the
server declares and answers the same plan as `action.plan`; `plan.apply` runs
it. An unknown name answers `setting.unknown`, a value outside the choices
`setting.choice`. The setting's own verb checks the caller's role.

`updates.auto` is the fleet rollout policy's `[defaults] update`
(`manual`, `auto`, `protected`), read from the applied
`config/_fleet/rollout.toml`. Applying its plan runs `config.source.propose`:
orca commits the edited document on an `orca/propose/<id>` branch as its own
unsigned, non-admin identity, pushes it and opens a change request on the
config repo's forge. The plan result carries the change request `url`. Until
that change is merged with an admin-signed commit and applied through the
config pipeline and `rollout.policy.apply`, `current` keeps the applied value
and `pending` shows "<value>: pending your approval" with the link.

A plugin adds update items with a `<plugin>.updates.list` tool answering
`UpdatesContribution`: `items`, each an item request as for plugin sections,
whose offers core mints the same way.
