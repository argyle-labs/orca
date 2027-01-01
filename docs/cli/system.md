# `orca system`

Manage system

## `orca system build`

Build a distributable package (deb, rpm, apk, PKGBUILD, pkg, homebrew, plg) from an orca binary; the format follows this host when omitted.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--format` | `deb \| rpm \| apk \| pkgbuild \| pkg \| homebrew \| plg` | no |  | Package format: deb / rpm / apk / pkgbuild / pkg / homebrew. Auto-detected when omitted. |
| `--out-dir` | `OUT_DIR` | no | `.` | Write the finished package into this directory. |
| `--binary` | `BINARY` | no |  | Binary to package (default: running executable). |
| `--arch` | `ARCH` | no |  | CPU architecture override for cross-compiled binaries (x86_64 or aarch64). |
| `--maintainer` | `MAINTAINER` | no | `Orca <noreply@orca.local>` | Maintainer string embedded in deb/rpm package metadata. |
| `--codesign-identity` | `CODESIGN_IDENTITY` | no |  | macOS Developer ID Application identity for codesign (binary signing). |
| `--pkg-sign-identity` | `PKG_SIGN_IDENTITY` | no |  | macOS Developer ID Installer identity for productsign (.pkg signing). |
| `--plg-url` | `PLG_URL` | no |  | `.plg` only — URL where the published `.plg` file itself will live (Unraid uses this to check for plugin updates). Defaults to the github-releases convention for this version. |
| `--plg-binary-url` | `PLG_BINARY_URL` | no |  | `.plg` only — URL where the binary payload will live. Defaults to the github-releases convention for the current arch. |

## `orca system install`

Install orca on this host before a daemon exists: the binary, PKI, every agent host, the daemon supervisor and, with `--service-user`, the service user.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--action` | `install` | no | `install` | Which create action to run. Defaults to `install`. |
| `--service-user` | `SERVICE_USER` | no |  | Service user name. When set, also runs the service-user bootstrap (`useradd`, group membership, linger, optional SSH key). Linux-only; no-op on macOS. |
| `--home-dir` | `HOME_DIR` | no |  | Home directory for the service user (default: `/var/lib/orca`). Ignored when `service_user` is unset. |
| `--admin-pubkey` | `ADMIN_PUBKEY` | no |  | SSH pubkey to append to the service user's `authorized_keys`. Ignored when `service_user` is unset. |
| `--port` | `PORT` | no |  | HTTP port the daemon supervisor should bind. Defaults to the workspace-wide `APP_REST_HTTP_PORT`. |

## `orca system uninstall`

Remove orca from this host (`--action remove`), or reap stale orca processes for a binary swap (`--action kill`).

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--action` | `remove \| kill` | no | `remove` | Which delete action to run. Defaults to `remove` (full uninstall). |

## Example

```sh
orca system build
```
