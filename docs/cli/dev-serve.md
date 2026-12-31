# `orca dev-serve`

Serve a locally built linux binary so fleet members can hot-reload it.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--binary` | `PATH` | no |  | Path to the binary to serve (default: target/x86_64-unknown-linux-gnu/release/orca) |
| `--port` | `PORT` | no | `12009` | Port to listen on (default: 12009) |

## Example

```sh
orca dev-serve
```
