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
| `--peer` | `HOST` | no |  | Run on a peer |

## Commands

| Command | Description |
|---|---|
| [`tool widget`](widget.md) | Manage widgets |
