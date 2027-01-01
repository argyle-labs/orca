# API cutover gaps

Generated from the committed [`openapi.json`](../../../openapi.json) and
[`cutover.toml`](../../../projects/api-docs/src/cutover.toml) by `orca docs generate`. Do not edit by hand.

Every `/v1` endpoint that exists or is planned. A row is `built` when the committed spec serves it
(a `?watch=true` row also needs the `watch` query parameter); built endpoints are documented in
[`docs/api/`](../../api/index.md). `planned` rows name the legacy tool ids they absorb: add them to
`cutover.toml`. [removed.md](removed.md) lists every legacy route and what absorbs it.

Per-slice detail (source, args, callers of every removed tool):

- [core](slices/core.md)
- [system](slices/system.md)
- [storage](slices/storage.md)
- [auth](slices/auth.md)
- [config](slices/config.md)
- [cli](slices/cli.md)
- [legacy-openapi.json](legacy-openapi.json): the pre-cutover spec
