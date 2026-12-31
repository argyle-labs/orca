# `orca quick`

Manage quick

## `orca quick update`

Manage update

### `orca quick update apply`

Apply the listed updates: `orca@<version>` rolls every system to that orca version through `system.update`; `plugin/<name>@<version>` installs that plugin version on this system through `plugin.update`. Each target runs with the caller's own role checks. Plan it first; the quick view offers it as a plan.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no |  | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--target` | `TARGETS...` | no |  | What to update, as `orca@<version>` (every system) or `plugin/<name>@<version>` (this system). Repeatable. |

### `orca quick update skip`

Stop offering one version of an update target in the quick view. A newer version is offered again.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no |  | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--target` | `TARGET` | yes |  | The version to stop offering, as `<target>@<version>`. |

## `orca quick view`

A compact panel for thin clients: ordered sections of items, each with a status, an optional badge and the offers it allows (open-url, copy, run-plan through plan/apply, navigate). Admins see what needs attention and every system; everyone sees their apps and this mesh. Plugins add sections with a `<plugin>.quick.contribute` tool; core mints their offers and checks the caller's role. Answers from a cache refreshed every 15 seconds.

## Example

```sh
orca quick update apply
```
