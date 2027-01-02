# `orca spec`

Maintain the spec/since field baseline

## `orca spec stamp`

Record every unrecorded field in spec/since at the workspace version; existing entries are never rewritten

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dir` | `DIR` | no | `projects/tool-registry/spec/since` |  |

## Example

```sh
orca spec stamp
```
