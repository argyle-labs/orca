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
[api-cutover-gaps/cli.md](dev/api-cutover-gaps/cli.md).

## Output

`--output table` (default) prints aligned columns, one row per item, then the
next page's cursor. `--output json` prints the reply as JSON. `watch` prints
one change per line as it happens.

## Remote dispatch

`--peer <system-id>` runs a resource verb on another system over the mTLS mesh;
that system enforces the same role checks as a local call. `watch` streams from
the local daemon only.

## Local commands

| Command | What |
|---|---|
| `orca` | print help |
| `orca serve` | web UI + REST + MCP-over-HTTP on `:12000` / `:12443` |
| `orca mcp-serve` | MCP stdio server; resource tools call the daemon over `/v1` |
| `orca daemon` | run the orca daemon in the foreground (SIGUSR1 park / SIGUSR2 reclaim) |
| `orca dev` | isolated dev daemon from the working checkout |
| `orca dev-serve` | serve a locally built linux binary for fleet hot-reload |
| `orca install` | install orca on this host: binary, PKI, agent hosts, daemon supervisor |
| `orca uninstall` | uninstall orca from this host (`--action kill` reaps stale processes) |
| `orca mesh` | mesh bootstrap, pairing and trust on this host |
| `orca hook` | handlers invoked by agent host hooks |
| `orca openapi emit` | print orca's OpenAPI 3 spec to stdout |
| `orca admin` | local-only user recovery and privileged appliers (never exposed over REST/MCP) |
| `orca secrets inject` / `orca secrets run` | resolve secret references into a file or a child's environment |

An unknown first argument fails with `unknown command '<name>'`. Plugins add no
CLI commands.
