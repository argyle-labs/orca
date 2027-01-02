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
| `plural` | `label` pluralized |
| `description` | the item schema's description |
| `icon` | last segment of the resource name |
| `nav` | `true`; a view with `false` is in `views` but not in `nav` |
| `group` | `operations` |
| `order` | unordered: after the ordered resources, sorted by label |
| `primary` | first of `name`, `title`, `label`, `hostname`, `id` the item has |
| `columns` | `id`, primary, status field, enum fields, timestamps (at most 6); when the item has none of these, its scalar fields |
| `sections` | Summary (scalars), one per object/list field, Timestamps |
| `forms` | the body fields of `create`, `patch` and `upsert`, with `required` and constraints |
| `verbs` | each declared method, plus `watch`, with its required role, step-up and second factor |
| `actions` | one per POST sub-resource route, sorted by name |
| `related` | one per GET sub-resource route, sorted by name |
| `status` | the first enum field named `status`, `state`, `health`, `phase` or `severity`, each value mapped to a severity |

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
  `title`, `description`, `path`, `access`, `form`, and `plannable`, which is
  true when the route takes the `dryRun` query parameter.
- A GET such as `/v1/backups/{id}/runs` is a `ViewRelated`: its `name`,
  `title`, `description`, `path`, `access` and `many`. A list has
  `many: true` and fills `columns`; a single read fills `sections`.

A sub-resource with both routes is in both lists.

An action's `description` is the one its request body type declares, and a
related entry's is its response item's. An action whose body has no fields,
and an item type with no description, leave it out.

When an item is an untagged union, its fallback columns are the scalar
fields every variant has, or the first variant's when they share none.
Secret fields are never columns in the fallback.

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
`description`, `icon`, `group`, `order`, `nav`, `primary` and `key`. `order`
needs `group`. The macro writes them to the type's schema as `x-orca-view`,
which is where the view builder reads them.

## Role filtering

`GET /v1/views` keeps only the verbs, actions and related entries whose role
the caller satisfies, and the forms of the verbs that remain. A resource the
caller can neither list nor get is dropped.
