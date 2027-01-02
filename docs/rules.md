# Rules and inference

## Rules

A rule is any `contract::rules::Rule<T>`: `check` refuses a value with an
`Invalid { path, message }`, `schema` adds its constraint to the JSON Schema and
`sql` renders it as a column check.

```rust
#[orca::object(store = persistent, rules(Before(start, end)))]
pub struct Window {
    #[orca(rules(Len(1..=64).and(Matches(SLUG)).and(NotIn(&["default"]))))]
    pub slug: String,
    #[orca(rules(Email))]
    pub contact: Option<String>,
    pub share: Percent,
    pub start: Timestamp,
    pub end: Timestamp,
}

#[orca::object(plain, rules(Range(0u8..=100)))]
pub struct Percent(u8);
```

Combinators come from `Chain`: `.and`, `.or`, `.not`, `.when(|v: &T| ..)`,
`.message("..")`. Built-ins: `Range`, `Len`, `NonEmpty`, `Matches`, `OneOf`,
`NotIn`, `Email`, `Url`, `Host`, `Cidr`, `Mac`, `Port`, `Duration`, `Cron`,
`Semver`, and the object rule `Before(a, b)`. A custom rule is a type that
implements `Rule<T>` and `Chain`.

The macro generates `Validate::validate` from every field rule, the object
rules, and the `Validate` of each field type that has one (so `Percent` carries
its range into `Window`); `Option` fields are checked when set. The error path
names the field, such as `share.0`. `Validate::rules_schema` merges the
constraints into a generated schema. Stored types run `validate` on every write.

## Inference

On a stored type, a field with no `#[orca(..)]` keys is declared by convention:

| Field | Declared as |
|---|---|
| `id: Id` (no other key) | `key` |
| `<entity>_id: Id` | `references = <Entity>` (indexed) |
| `name`, `title`, `label` | `sort, search` plus `unique` for `name` when `id` is the key, else `index` |
| `created_at`, `updated_at: Timestamp` | `default = now` |
| `bool` | `index` |

Any declared key replaces the convention for that field. `not_unique`,
`not_filterable` and `not_searchable` turn single parts off. The type's docs
list what was inferred.
