# Access gaps and action items

When an upstream system refuses orca for lack of access, the plugin answers
with the exact steps an operator runs, and orca keeps them as a **pending
action item** until the operator marks them done. A raw upstream error is
never the answer to an access problem.

## Rules

- **orca never performs root actions.** Anything only the superuser may do
  (root-only settings, device passthrough, ACL grants) comes back as a command
  for the operator, with the host it runs on and the account it runs as
  (`sudo /usr/sbin/<tool> …` on a named node). orca retries the blocked call
  once the item is marked done.
- **A create that carries root-only settings still creates.** It leaves those
  settings out, succeeds with the credential orca has, and returns the command
  that applies them under `actionRequired`.
- **Every plugin's bootstrap grants every privilege its operations use**, to
  each principal that needs it (a privilege-separated Proxmox token only gets
  what its user also has, so grants go to both). A test pins the privilege set
  against the upstream's own permission data where one exists.
- **Every plugin with an access model has a coverage check**: it compares the
  privileges its operations need with what orca's credential holds and returns
  each gap as an action item with the exact grant (the `pveum` command for
  Proxmox, the UI path for OPNsense). `proxmox.access_coverage` and
  `opnsense.privileges` are the reference implementations.

## The result shape

The steps are `contract::ManualSteps` (re-exported by
`plugin_toolkit::remediation`), as JSON:

```json
{
  "type": "manual",
  "reason": "orca@pve!orca lacks SDN.Use on /sdn/zones/localnetwork/vmbr0",
  "missingAccess": { "type": "permission", "principal": "orca@pve!orca",
                     "privilege": "SDN.Use", "path": "/sdn/zones/localnetwork/vmbr0",
                     "role": "PVESDNUser" },
  "steps": [
    { "title": "Grant the role to the user", "detail": "…",
      "command": "sudo /usr/sbin/pveum acl modify /sdn/zones/localnetwork/vmbr0 --users 'orca@pve' --roles PVESDNUser",
      "host": "any node of the Proxmox cluster behind endpoint 'node-14'", "runAs": "a sudoer on that node" },
    { "title": "Grant the role to the token", "detail": "…",
      "command": "sudo /usr/sbin/pveum acl modify /sdn/zones/localnetwork/vmbr0 --tokens 'orca@pve!orca' --roles PVESDNUser", "…": "…" }
  ],
  "completion": {
    "inputs": [{ "name": "password", "label": "…", "secret": true, "arg": "password" }],
    "check": { "tool": "proxmox.access_coverage", "args": { "endpoint": "node-14" } },
    "retry": { "tool": "proxmox.post_create_vm_nodes_node_lxc", "args": { "…": "…" } }
  },
  "actionId": "…"
}
```

`missingAccess` is `permission` (principal, privilege, path, role) or
`rootOnly` (setting, superuser). `completion` says what finishes the item:
`inputs` are values the operator passes back (`saveTo` a secret or setting,
`arg` feeds the retry), `check` is a read that proves the steps took effect,
`retry` is the call orca repeats.

## Returning it

- **Failure**: `plugin_toolkit::remediation::blocked(code, detail, steps)`.
  orca records the item and stamps `actionId` on the error's `remediation`.
- **Success with follow-up**: put the steps under `actionRequired` in the
  output (or in a unit item's `payload`).
- **api-surface ops** (the generated `<plugin>.<op>` tools run by core): add a
  read-only `#[orca::tool(domain = "<plugin>", verb = "upstream_remediation")]`
  taking `{tool, status, body, args}` and returning `{action: null}` or
  `{action: {code, detail, steps, stripArgs?, replaceArgs?, retry?}}`. Core
  calls it on any non-2xx upstream reply (with sensitive args redacted) and
  sets `completion.retry` to the original call itself, replacing any the hook
  set; every sensitive argument, at any depth, is left out of the stored call
  and asked for again as a secret input bound to its path. With `stripArgs` or
  `replaceArgs` (only for keys the plugin lists as safe to apply after a
  create) core reruns the op and returns `{result, actionRequired}`; it never
  does so for a call that starts the guest or touches `unprivileged`,
  `firewall`, `protection`, `hookscript` or a routing argument.
  `proxmox.upstream_remediation` is the reference.
- **Commands are validated.** A plugin builds a command only from values that
  pass strict checks (numeric ids, `[a-z0-9_]` keys, plain paths), shell-quotes
  every value and never embeds a sensitive one; otherwise the step carries no
  command.

## What orca keeps

An item is kept only when its completion stays inside the tool that raised
it: `retry.tool` is that tool, `check.tool` and every `saveTo` name are in
its plugin's namespace (`proxmox.…`), and the check only reads (neither a
data mutation nor `core_planned`). For
api-surface ops core drops the hook's check. The item records the caller and
role of the blocked call; completing it needs at least that role, and that
role must be enough for the retried tool. An api-surface op's output is the
upstream's reply, so its `actionRequired` counts only when core built it.
Other steps are returned without their completion and are not kept.

## Lifecycle

Items persist in the `action_items` table, deduplicated while pending, and
survive restarts. They are `action` activities: `orca activities list --kind action`
shows them (`--state pending|running|completed|dismissed`), and
`orca activities patch --id <id> --state completed [--value name=value]… [--secret-value name=value]…`
validates the values, then claims the item (pending to running; a second
caller is refused), saves the
values, runs the check, retries the call and closes it. A secret input is
accepted only through `--secret-value` (`secretValues`). When the check or
retry fails the item returns to pending with the failure recorded, passed-back
values redacted. Only admins list, complete or dismiss items, and `orca activities patch --id <id> --state dismissed` (also clears a claim left running) drops
it. CLI errors print the steps as numbered commands with `on:` / `as:` lines;
MCP carries the steps as `structuredContent`; the web UI lists pending items
on its Actions page with copyable commands, value inputs, the check and retry
calls Done will run (tool and arguments), and a Done button.
