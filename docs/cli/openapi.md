# `orca openapi`

Print orca's OpenAPI 3 spec to stdout as raw JSON, with no envelope

## `orca openapi emit`

Print the live OpenAPI 3 JSON spec to stdout (no envelope, no server boot)

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--plugin-manifest` | `PATH...` | no |  | Plugin tool manifest (the JSON array a plugin prints under ORCA_PLUGIN_DUMP_MANIFEST=1) whose tools to include; repeatable |

## Example

```sh
orca openapi emit
```
