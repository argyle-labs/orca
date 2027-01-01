# `orca docs`

Generate the REST, MCP, CLI and seam references

## `orca docs generate`

Write the REST, MCP, CLI, seam and cutover references from the registrations

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--spec` | `SPEC` | no | `openapi.json` | The OpenAPI 3.1 JSON spec the REST reference renders |
| `--out` | `OUT` | no | `docs` | The directory that holds the reference trees |

## Example

```sh
orca docs generate
```
