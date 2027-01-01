# `orca daemon`

Run the orca daemon (REST, MCP and mesh) in the foreground.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `-p, --port` | `PORT` | no |  | HTTP port to bind. Unset ⇒ resolved per-instance via `db::ports::http_port()` (env > persisted DB port > const). |

## Example

```sh
orca daemon
```
