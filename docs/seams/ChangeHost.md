# ChangeHost

Opens a change, such as a pull request, from a pushed branch on a forge.

| Trait | Domain | Version | Feeds |
|---|---|---|---|
| `ChangeHost` | `change_host` | 1 | — |

## Ops

### `open`

#### Args

| Field | Type | Required | Description |
|---|---|---|---|
| `base` | `string` | yes | The branch the change merges into. |
| `body` | `string` | yes |  |
| `head` | `string` | yes | The pushed branch carrying the change. |
| `repoUrl` | `string` | yes | Web URL of the repository, e.g. `https://gitea.example/org/repo`. |
| `title` | `string` | yes |  |

#### Output (`ChangeRequest`)

| Field | Type | Required | Description |
|---|---|---|---|
| `number` | `integer (uint64)` | yes | The number the forge gave the change request. |
| `repoUrl` | `string` | yes | Web URL of the repository. |
| `status` | `ChangeStatus` | yes | One of: `open`, `merged`, `closed`. |
| `url` | `string` | yes | Web page of the change request, for a person to review and merge. |

Errors: `anyhow::Error`

### `status`

#### Args

| Field | Type | Required | Description |
|---|---|---|---|
| `number` | `integer (uint64)` | yes | The number the forge gave the change request. |
| `repoUrl` | `string` | yes | Web URL of the repository. |

#### Output (`ChangeRequest`)

| Field | Type | Required | Description |
|---|---|---|---|
| `number` | `integer (uint64)` | yes | The number the forge gave the change request. |
| `repoUrl` | `string` | yes | Web URL of the repository. |
| `status` | `ChangeStatus` | yes | One of: `open`, `merged`, `closed`. |
| `url` | `string` | yes | Web page of the change request, for a person to review and merge. |

Errors: `anyhow::Error`
