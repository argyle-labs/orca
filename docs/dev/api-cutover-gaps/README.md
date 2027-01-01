# API cutover gaps

Per-domain records of legacy tools and their v1 replacements: [auth](auth.md), [config](config.md), [core](core.md), [storage](storage.md), [system](system.md).

## New v1 endpoints

| Endpoint | Status |
| --- | --- |
| `GET /v1/meshes`, `GET /v1/meshes/{id}`, `?watch=true` | built |
| `POST /v1/meshes` (link with an invite token; step-up) | built |
| `PATCH /v1/meshes/{id}` (approve, change granted scopes; step-up) | built |
| `DELETE /v1/meshes/{id}` (revoke) | built |
| `POST /v1/meshes/{id}/invite` | built |
| `GET /v1/meshes/{id}/grants` | built |
| `GET /v1/{workloads,titles,shares,systems}?mesh=` (rows tagged `mesh`) | built |
| `POST`/`PATCH`/`DELETE /v1/{workloads,titles,shares,systems}` with `mesh` (routed to the home mesh) | built |
