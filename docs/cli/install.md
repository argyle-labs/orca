# `orca install`

Install orca on this host: binary, PKI, agent hosts and the daemon supervisor

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--action` | `install` | no | `install` | Which create action to run. Defaults to `install`. |
| `--service-user` | `SERVICE_USER` | no |  | Service user name. When set, also runs the service-user bootstrap (`useradd`, group membership, linger, optional SSH key). Linux-only; no-op on macOS. |
| `--home-dir` | `HOME_DIR` | no |  | Home directory for the service user (default: `/var/lib/orca`). Ignored when `service_user` is unset. |
| `--admin-pubkey` | `ADMIN_PUBKEY` | no |  | SSH pubkey to append to the service user's `authorized_keys`. Ignored when `service_user` is unset. |
| `--port` | `PORT` | no |  | HTTP port the daemon supervisor should bind. Defaults to the workspace-wide `APP_REST_HTTP_PORT`. |

## Example

```sh
orca install
```
