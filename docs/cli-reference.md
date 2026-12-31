# CLI reference

`orca` is the command-line surface. Every resource command is generated from the
same declaration that drives REST and MCP, so the generated
[CLI reference](cli/index.md) is the authoritative list of commands and flags.
`orca --help` and `orca <command> --help` show the same thing for the running
build.

A few built-in commands are process entrypoints rather than resources: the
server, the MCP stdio bridge, the daemon, dev mode, Claude Code hooks, the
OpenAPI emitter and local-only admin recovery. They are listed in the generated
reference too. Plugins add no CLI commands.

## Remote dispatch

A command that takes a system id runs on the system that id names, over the mTLS
mesh; that system enforces the same role checks as a local call.

Operations removed in the v1 cutover and not yet rebuilt are tracked in
[api-cutover-gaps](dev/api-cutover-gaps/README.md).
