# ReleaseHost

Lists a repository's releases and marks one a prerelease or not.

| Trait | Domain | Version | Feeds |
|---|---|---|---|
| `ReleaseHost` | `release_host` | 1 | — |

## Ops

### `release`

#### Args

| Field | Type | Required | Description |
|---|---|---|---|
| `repoUrl` | `string` | yes | Web URL of the repository, e.g. `https://gitea.example/org/repo`. |
| `tag` | `string` | yes | Release tag, e.g. `v0.3.1`. |

#### Output (`ReleaseState`)

| Field | Type | Required | Description |
|---|---|---|---|
| `assets` | `integer (uint32)` | yes | Number of assets attached to the release. |
| `draft` | `boolean` | yes |  |
| `prerelease` | `boolean` | yes |  |
| `repoUrl` | `string` | yes | Web URL of the repository, e.g. `https://gitea.example/org/repo`. |
| `tag` | `string` | yes | Release tag, e.g. `v0.3.1`. |

Errors: `anyhow::Error`

### `set_prerelease`

#### Args

| Field | Type | Required | Description |
|---|---|---|---|
| `prerelease` | `boolean` | yes | `true` puts the release on beta only; `false` promotes it to stable. |
| `repoUrl` | `string` | yes | Web URL of the repository, e.g. `https://gitea.example/org/repo`. |
| `tag` | `string` | yes | Release tag, e.g. `v0.3.1`. |

#### Output (`ReleaseState`)

| Field | Type | Required | Description |
|---|---|---|---|
| `assets` | `integer (uint32)` | yes | Number of assets attached to the release. |
| `draft` | `boolean` | yes |  |
| `prerelease` | `boolean` | yes |  |
| `repoUrl` | `string` | yes | Web URL of the repository, e.g. `https://gitea.example/org/repo`. |
| `tag` | `string` | yes | Release tag, e.g. `v0.3.1`. |

Errors: `anyhow::Error`
