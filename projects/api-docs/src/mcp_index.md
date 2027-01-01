# orca MCP reference

Generated from the registered tools by `orca docs generate`. Do not edit by hand.

## Connect

| Transport | How |
|---|---|
| stdio | run `orca mcp-serve`; it serves the local daemon's tool catalog |
| HTTP | `POST /api/mcp` with JSON-RPC 2.0 bodies; `GET /api/mcp/catalog` lists the tools |

## Auth

| Transport | Credential |
|---|---|
| stdio | `ORCA_TOKEN`, else `ORCA_MCP_TOKEN` |
| HTTP | `Authorization: Bearer <token>` or the `orca_session` cookie |

`tools/list` returns only the tools your role may call.

## Names

A resource tool's MCP name replaces `.` with `_`. Each tool maps to the REST
operation in its row; the MCP input is that operation's request body.
