# settings

## `settings_get`

Read settings.

### Input

None.

## `settings_patch`

Set fields of settings; `dryRun` returns the plan.

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `allowedRefs` | `object or null` | no | Allowed ref prefixes per secrets source; each source given has its list replaced. Setting it needs `super-admin` and a caller on this system. |
| `autoUpdate` | `boolean or null` | no |  |
| `channel` | `Channel or null` | no | One of: `stable`, `beta`. |
| `configRepo` | `ConfigRepoUpsertArgs or null` | no | The config repo to reconcile to. Setting it needs `super-admin` and a caller on this system. |
| `dryRun` | `boolean` | no | Describe the change without applying it: the verb reports what it would do and changes nothing. |
| `releaseSources` | `array or null` | no | The full ordered list of release sources, each `gitea[=URL]` or `github[=URL]`; replaces the current list. |
| `timezone` | `string or null` | no | IANA timezone, e.g. `America/Chicago`. |
