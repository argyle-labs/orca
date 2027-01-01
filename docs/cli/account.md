# `orca account`

Manage account

## `orca account create`

Record an account on a unit, backed by an orca secret no other account uses. With managed, the provider creates it on the unit from the secret's current value.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no |  | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--unit-id` | `UNIT_ID` | yes |  |  |
| `--name` | `NAME` | yes |  |  |
| `--kind` | `KIND` | yes |  |  |
| `--provider` | `PROVIDER` | yes |  |  |
| `--secret-ref` | `SECRET_REF` | yes |  |  |
| `--role` | `ROLES...` | no |  |  |
| `--managed` | `flag` | no |  |  |
| `--tag` | `TAGS...` | no |  |  |
| `--owner-user-id` | `OWNER_USER_ID` | no |  | The orca user this app login belongs to. Owning it is the authority to reveal or rotate it through `account.credential.*`. Only an `app_user` account can have an owner. |

## `orca account credential`

Manage credential

### `orca account credential overview`

For the signed-in person: each app login that is theirs, how to sign in to it, every way they can reach it ranked, and the reveal and change-password actions. Never carries a credential value.

### `orca account credential reveal`

Shows a person their own credential for one app account, signed in themselves. Owning the account is the authority; a delegated token is not the owner acting. Every reveal is audited.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--account-id` | `ACCOUNT_ID` | yes |  |  |

### `orca account credential rotate`

Rotate one app account's credential: a new value is stored, applied in the app, and verified. Its owner, signed in themselves, or an admin may rotate it. The new value is returned once, in this answer, and is never kept in a plan. dryRun returns the plan to pass to activities.patch.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no |  | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--account-id` | `ACCOUNT_ID` | yes |  |  |

## `orca account delete`

Forget an account. Refused while other units hold it or a rotation is unfinished. A managed account is deleted from its unit first. The secret is left in place and reported.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no |  | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `<ID>` | `ID` | yes |  |  |

## `orca account detail`

One account by id. Never returns a credential value.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `<ID>` | `ID` | yes |  |  |

## `orca account holder`

Manage holder

### `orca account holder create`

Record that a unit holds an account's credential in a provider setting. Rotation pushes new values only to recorded holders and refuses when a provider declares an unrecorded one.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no |  | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--account-id` | `ACCOUNT_ID` | yes |  |  |
| `--consumer-unit-id` | `CONSUMER_UNIT_ID` | yes |  |  |
| `--provider` | `PROVIDER` | yes |  |  |
| `--setting` | `SETTING` | yes |  |  |

### `orca account holder delete`

Forget that a unit holds an account's credential. The unit's setting is not changed.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no |  | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--account-id` | `ACCOUNT_ID` | yes |  |  |
| `--consumer-unit-id` | `CONSUMER_UNIT_ID` | yes |  |  |
| `--provider` | `PROVIDER` | yes |  |  |
| `--setting` | `SETTING` | yes |  |  |

### `orca account holder list`

The units recorded as holding an account's credential, with the provider and setting each holds it in.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--account-id` | `ACCOUNT_ID` | yes |  |  |

## `orca account list`

List accounts on every unit, filtered by unit, kind or tag. Never returns a credential value.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--unit-id` | `UNIT_ID` | no |  |  |
| `--kind` | `KIND` | no |  |  |
| `--tag` | `TAG` | no |  |  |
| `--limit` | `LIMIT` | no |  |  |
| `--cursor` | `CURSOR` | no |  |  |

## `orca account overview`

Every account orca manages, counted by kind and app, with its roles.

## `orca account recover`

Finish an interrupted rotation: restore the stored value held before it and push that value to the owning unit and every bound holder. Refused while any orca process on this host is still rotating the account.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no |  | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `<ID>` | `ID` | yes |  |  |

## `orca account rotate`

Rotate a managed account's credential: store a new value keeping the previous one restorable, apply it on the owning unit and every bound holder, then verify all of them. Any failure restores every unit and the stored value. dryRun lists the units that would change.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no |  | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `<ID>` | `ID` | yes |  |  |

## `orca account rotation`

Manage rotation

### `orca account rotation list`

The rotation journal of one account, newest first: each rotation's last step and outcome.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--account-id` | `ACCOUNT_ID` | yes |  |  |

## `orca account update`

Change an account's roles, enabled state or tags. A managed account's roles and enabled state are applied on its unit first.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no |  | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `<ID>` | `ID` | yes |  |  |
| `--role` | `ROLES...` | no |  |  |
| `--enabled` | `true \| false` | no |  |  |
| `--tag` | `TAGS...` | no |  |  |
| `--owner-user-id` | `OWNER_USER_ID` | no |  | Hand this app login to another orca user. |
| `--clear-owner` | `flag` | no |  | Take this app login away from its owner. |

## `orca account verify`

Check that the live credential on the owning unit and every bound holder matches the stored value. Reports drift per unit; never returns a value.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no |  | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `<ID>` | `ID` | yes |  |  |

## Example

```sh
orca account create --unit-id <UNIT_ID> --name <NAME> --kind <KIND> --provider <PROVIDER> --secret-ref <SECRET_REF>
```
