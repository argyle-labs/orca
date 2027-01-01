# API cutover gaps

Per-domain records of legacy tools and their v1 replacements: [auth](auth.md), [config](config.md), [core](core.md), [storage](storage.md), [system](system.md).

## New v1 endpoints

| Endpoint | Status |
| --- | --- |
| `GET /v1/meshes`, `GET /v1/meshes/{id}`, `?watch=true` | built |
| `POST /v1/meshes` (link with an invite token) | built |
| `PATCH /v1/meshes/{id}` (change granted scopes) | built |
| `DELETE /v1/meshes/{id}` (revoke) | built |
| `POST /v1/meshes/{id}/invite` | built |
| `POST /v1/meshes/{id}/approve` | built |
| `GET /v1/meshes/{id}/grants` | built |
