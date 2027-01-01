# plugin

## `plugin.serve_asset`

Serve a plugin release asset from GitHub on behalf of a peer that lacks the `github_token` secret. Fetches the asset for the requested `target` using the holder's own token, then returns the verified bytes base64-encoded.

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `name` | `string` | yes | Plugin name (also its `target_software` and release-asset prefix). |
| `prerelease` | `boolean` | no | Include prerelease (`-rc`) tags when resolving the newest release. |
| `repo_url` | `string` | yes | Ignored: the holder resolves the repo from its own catalog by `name`. |
| `target` | `string` | yes | Rust target triple of the REQUESTER (e.g. `x86_64-unknown-linux-musl`). The holder may be a different arch, so the caller MUST specify the asset it needs. |
| `version` | `string or null` | no | Explicit version/tag (leading `v` optional). Omit for the newest release. |
