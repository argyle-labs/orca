# Resource views

Every v1 resource carries a view: the metadata peacock needs to render its
nav entry, list, detail and form screens without any hand-written UI code.
Views are derived by convention from the resource's registered routes and
its `#[orca::object]` schemas. Plugins' seam-backed resources get views the
same way, with nothing registered by hand.

## Where views appear

| Surface | Content |
| --- | --- |
| `openapi.json` | `tags[].x-orca-view` per resource; `components.schemas.ViewsDocument` |
| `views.json` (repo root) | the full views document, committed; `orca views emit > views.json` |
| `docs/views.schema.json` | the versioned JSON Schema; `orca views schema > docs/views.schema.json` |
| `GET /v1/views` | the views document filtered to the caller's role |

Drift tests fail when `views.json` or `docs/views.schema.json` differ from
what the binary emits, exactly like `openapi.json`.

Peacock generates typed screens and routes at build time from the committed
`views.json`, and renders plugin-provided resources at runtime from
`GET /v1/views`.

## Document shape

`ViewsDocument { version, nav, views }`. `version` is
`contract::view::VIEWS_SCHEMA_VERSION`; it increases on any breaking change
to the shape. `nav` lists groups in display order, each with its `name`,
`title` and ordered `resources`. `views` maps a resource name to its
`ResourceView`, which carries everything a generic client needs: the
collection `path`, list columns, detail sections, forms, verbs, actions and
related data.

## Conventions

| Field | Default |
| --- | --- |
| `path` | the collection path, such as `/v1/mounts` |
| `label` | singular, title-cased last segment of the resource name |
| `plural` | `label` pluralized; a singleton's is its `label` |
| `description` | the item schema's description |
| `icon` | last segment of the resource name |
| `nav` | `true`; a view with `false` is in `views` but not in `nav` |
| `group` | `operations` |
| `order` | unordered: after the ordered resources, sorted by label |
| `primary` | first of `name`, display name, `label`, `title`, `hostname`, `username`, `domain`, `host`, `target`, `repository` the item has; otherwise `id` |
| `columns` | 3 to 6 fields, in the order under [Columns](#columns) |
| `sections` | Summary (scalars), one per object/list field, Timestamps |
| `forms` | the body fields of `create`, `patch` and `upsert`, with `required` and constraints |
| `verbs` | each declared method, plus `watch`, with its required role, step-up and second factor |
| `actions` | one per POST sub-resource route, sorted by name |
| `related` | one per GET sub-resource route, sorted by name |
| `status` | the first enum field named `status`, `state`, `health`, `phase` or `severity`, each value mapped to a severity; otherwise an enum inside an object named `health`, `status` or `observed` |

Titles write known initialisms in capitals: `rotate_ca` is "Rotate CA". The
list is `INITIALISMS` in `projects/contract/src/view.rs`.

Field constraints come from the JSON Schema the rules emit: `minimum`,
`maximum`, `minLength`/`minItems`, `maxLength`/`maxItems`, `pattern`,
`format`, and enum `options`.

Forms never hold the dry-run field, nor the `id` a path already carries.
`bulk-patch` has no form.

## Actions and related data

A resource's own routes shape its columns, sections, forms and verbs. Its
sub-resource routes become actions and related entries:

- A POST such as `/v1/mounts/{id}/remount` is a `ViewAction`: its `name`,
  `title`, `description`, `path`, `access`, `form`, `result`, and `plannable`,
  which is true when the route takes the `dryRun` query parameter. `result`
  describes the fields of the `value` an applied action answers with, as a
  section's details do; for a list, the fields of each item. It is empty when
  the value has no named fields.
- A GET such as `/v1/backups/{id}/runs` is a `ViewRelated`: its `name`,
  `title`, `description`, `path`, `access` and `many`. A list has
  `many: true` and fills `columns`; a single read fills `sections`.

A sub-resource with both routes is in both lists.

An action's `description` is the one its request body type declares, and a
related entry's is its response item's. Every description is plain text:
link syntax and backticks are removed. An action whose body has no fields,
and an item type with no description, leave it out.

## Columns

Columns run primary, status, other enums, names of referenced resources,
booleans, remaining scalars, timestamps. They leave out:

- `id`, unless it is the primary;
- an id whose name is beside it: `shareName` stands for `shareId`;
- secrets, lists, objects, long text such as `description`, and integer row
  revisions.

An item with fewer than three takes enums, then scalars, from one level
inside its objects. A column `key`, and the status `field`, is then a dotted
path such as `health.state`.

When an item is an untagged union, its columns come from the fields every
variant has, or from the first variant's when they share none.

`view(columns = [...])` on the type names the columns and their order
instead. `sortable` is true when the list's `sort` parameter takes the
column's key.

A `bytes` widget is an integer whose key ends in `Bytes` or `_bytes`.

## Nested fields

A form field and a section's detail describe what they hold:

- `fields` are the properties of an object, or of each item when a list
  holds objects. Nesting stops at three levels, or when a type repeats; a
  field at the limit keeps its `widget` and has no `fields`.
- `item`, on form fields, is the widget of a scalar list's items. Their enum
  options are in `constraints.options`.
- `reference` is the resource whose id the field holds: the one its
  `x-orca-ref` names, or for `<x>Id` and `<x>_id` the one resource whose
  singular name is `<x>`. It is absent when nothing matches. Columns carry it
  too.

A section for one object lists that object's fields under dotted keys, such
as `health.state` in the Health section, so its title is not repeated.

An `x-orca-ref` of `""` says the field refers to no resource.

**Limitation: tagged unions.** The document has no way to express
alternatives. An object that is a tagged union carries only its first
variant's `fields`, in forms and in details, so a client cannot draw or fill
in the other variants from this document.

## Navigation groups

`NavGroupKey` is a closed set, in display order: `overview`, `systems`,
`network`, `storage`, `home`, `media`, `access`, `operations`. Every core
resource declares its group and order, or `nav = false`; a test in
`projects/inventory-tests` fails when one does not. A resource that declares
neither, such as a plugin-provided one, goes to the end of `operations`.

## Overrides

A resource's item type overrides any convention with `view(...)` on its
`#[orca::object]`:

```rust
#[orca::object(
    description = "A storage provider.",
    resource = "storage",
    verbs(list, get, watch),
    view(group = Storage, order = 3, plural = "Storage"),
)]
```

The keys are the fields of `contract::view::ViewHints`: `label`, `plural`,
`description`, `icon`, `group`, `order`, `nav`, `primary`, `status`,
`columns` and `key`. `primary`, `status` and `columns` name fields as the API
spells them, and the last two may be dotted paths; an unknown field does not compile. `order`
needs `group`. The macro writes them to the type's schema as `x-orca-view`,
which is where the view builder reads them.

## Role filtering

`GET /v1/views` keeps only the verbs, actions and related entries whose role
the caller satisfies, and the forms of the verbs that remain. A resource the
caller can neither list nor get is dropped.
