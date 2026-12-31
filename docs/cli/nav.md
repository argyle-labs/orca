# `orca nav`

Manage nav

## `orca nav search`

Pages and tabs the caller may open, ranked for what they typed: label prefix first, then substring.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--query` | `QUERY` | yes |  | What the person typed. |

## `orca nav view`

The app navigation for the caller: sections, items and area tabs. A member sees their media; admins also see the fleet, access and delivery.

## Example

```sh
orca nav search --query <QUERY>
```
