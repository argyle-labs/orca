# Quick view

`quick.view` (CLI `orca quick view`, REST `/api/v1/quick.view`, MCP the same
tool) answers a compact panel that a thin client, such as a menu-bar app,
renders with no per-feature code. It answers from a cache that a background
task refreshes every 15 seconds; a request does no network I/O. Until the first
refresh lands, `refreshedAt` is absent and only the apps and mesh sections
appear.

## Shape

`QuickView` has `attentionCount`, `highest` (the worst item status) and ordered
`sections`. A section has a `key`, a `title` and `items`. An item has a `key`,
`label`, `subtitle`, `icon` (`attention`, `system`, `app`, `mesh`, `plugin`),
`status` (`ok`, `warn`, `critical`, `unknown`), an optional `badge` and `offers`.

An offer is an `AllowedAction`. Its `opens.kind` is one of:

* `open_url`: open `url` in a browser;
* `copy`: copy `value` to the clipboard;
* `plan`: run a fix through `action.plan` then `plan.apply`; the plan carries
  any typed confirmation phrase;
* `link`: navigate to a destination in the full UI.

`intent: destructive` marks a destructive offer. `available: false` with a
`reason` marks one the caller cannot run.

## Sections

1. **Needs attention** (admins): every pending action item, a config commit
   held for approval, and every member whose disk is low ("Disk low on mint:
   34 GB free") with a "Free up space…" `plan` offer for `disk.cleanup` on that
   member. `attentionCount` is the number of these items.
2. **Systems** (admins): every mesh member with its health and best address
   (a name before a LAN address before a tailnet address). Offers: open its UI,
   copy the address, copy an `ssh` command, wake a sleeping or unreachable
   member (`system.power.wake`, through plan/apply), and sleep this host
   (`system.power.sleep`).
3. **Apps**: services with a web route, with their best URL. Admins see every
   service; others see the services they hold an account on.
4. **Mesh**: this mesh's name and the endpoint in use, with offers to open the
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
