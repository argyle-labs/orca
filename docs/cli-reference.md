# CLI reference

`orca` is the command-line surface. Every command is one of two shapes:

1. **Resources**: `orca <resource> <verb>`. Each `/v1` resource registration
   (`#[orca::object(resource = …)]`) produces its REST paths, MCP tools,
   OpenAPI operations and CLI commands from one declaration. Verbs are `list`,
   `get`, `create`, `patch`, `bulk-patch`, `delete` and `watch`, plus
   sub-resources (`orca users tokens create`). Filter, sort, draft and change
   fields are typed flags, documented by their field descriptions; enum fields
   take only their listed values. The CLI calls the daemon over `/v1` REST.
2. **Local commands**: process entrypoints and host bootstrap, listed below.

The per-resource reference is generated in [`docs/cli/`](cli/). `orca --help`
and `orca <resource> --help` always match the running build.

Commands removed or renamed by the `/v1` cutover are in
[api-cutover-gaps/slices/cli.md](dev/api-cutover-gaps/slices/cli.md).

## Output

`--output table` (default) prints aligned columns, one row per item, then the
next page's cursor. `--output json` prints the reply as JSON. `watch` prints
one change per line as it happens.

## Remote dispatch

A verb that takes a system id runs on that system over the mTLS mesh; that
system enforces the same role checks as a local call. `watch` streams from the
local daemon only.

## Local commands

Process entrypoints and host bootstrap (`serve`, `daemon`, `install`, `mesh`, `docs` and the rest) are
listed with their flags in the generated [CLI reference](cli/index.md).

An unknown first argument fails with `unknown command '<name>'`. Plugins add no
CLI commands.
