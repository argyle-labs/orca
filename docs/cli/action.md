# `orca action`

Manage action

## `orca action plan`

Plans a fix a view offered to the caller: runs that fix's verb as a dry run and answers the plan activities.patch runs. Only the person it was offered to can plan it, and the verb's own role and ownership checks apply.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--offer-id` | `OFFER_ID` | yes |  | The fix a view offered you, from its `opens.offer`. |

## Example

```sh
orca action plan --offer-id <OFFER_ID>
```
