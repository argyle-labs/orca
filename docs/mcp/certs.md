# certs

## `certs_create`

Create certs; `dryRun` returns the plan.

REST: `POST /v1/certs` (`certs_create`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `capability` | `string or null` | no | `general` (the default) or `sensitive`. |
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `kind` | `CertKind` | no | `ca` is the orca CA with its server certificate; `plugin` is a certificate issued to one plugin. One of: `ca`, `plugin`. |
| `pluginId` | `string or null` | no | The plugin to issue for; `plugin` needs it. |

### Output (`Mutation_for_OrcaCert`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `OrcaCert` | no | A certificate in this host's PKI directory. Keys are never returned, only their path. |

## `certs_get`

Read certs.

REST: `GET /v1/certs/{id}` (`certs_get`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `id` | `string` | yes |  |

### Output (`OrcaCert`)

| Field | Type | Required | Description |
|---|---|---|---|
| `capability` | `string or null` | no | `general` or `sensitive`; set on the create that issues it. |
| `certPath` | `string` | yes |  |
| `id` | `string` | yes | `ca`, or the plugin id. |
| `keyPath` | `string or null` | no |  |
| `kind` | `CertKind` | yes | `ca` is the orca CA with its server certificate; `plugin` is a certificate issued to one plugin. One of: `ca`, `plugin`. |
| `serverCertPath` | `string or null` | no | The server certificate beside the CA. |

## `certs_list`

List certs: paged, searchable, filterable and sortable.

REST: `GET /v1/certs` (`certs_list`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `cursor` | `string or null` | no | Cursor from the previous page's `nextCursor`; omit for the first page. |
| `filter` | `CertFilter` | no | The resource's typed filter. |
| `limit` | `integer or null` | no | Rows per page, 1 to 200; 50 when omitted. |
| `q` | `string or null` | no | Server-side search text. |
| `sort` | `Sort_for_CertSortKey or null` | no |  |

### Output (`Page_for_OrcaCert`)

| Field | Type | Required | Description |
|---|---|---|---|
| `findings` | `Finding[]` | no | Findings about the collection as a whole, such as a provider that could not be read; per-item findings stay on each item. |
| `items` | `OrcaCert[]` | yes | Rows for this page (already limited to the effective page size). |
| `nextCursor` | `string or null` | no | Opaque cursor for the next page, or `None` if this is the last page. |
| `total` | `integer or null` | no | Total number of rows across all pages, when cheap to compute (in-memory lists). `None` when the source can't count without scanning. |
