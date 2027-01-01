# `orca dev-park`

Start an in-process dev server that parks the stable daemon on the port and reclaims it on exit. The isolated working-checkout overlay is the `dev` resource.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `-p, --port` | `PORT` | no |  | HTTP port for the in-process parking dev server. Unset ⇒ resolved per-instance via `db::ports::http_port()` (env > persisted DB port > const). |

## Example

```sh
orca dev-park
```
