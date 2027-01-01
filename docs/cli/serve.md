# `orca serve`

Start the orca web server (docs + services UI)

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dev` | `flag` | no | `false` | Dev mode: spawn Vite dev server for hot reload |
| `-p, --port` | `PORT` | no |  | HTTP port to bind. Unset ⇒ resolved per-instance via `db::ports::http_port()` (env `ORCA_HTTP_PORT` > persisted DB port > const `APP_REST_HTTP_PORT`). An explicit `--port` overrides all. |

## Example

```sh
orca serve
```
