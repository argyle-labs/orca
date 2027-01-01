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
to the shape. `nav` lists groups in order, each with its resources in
order. `views` maps a resource name to its `ResourceView`.

## Conventions

| Field | Default |
| --- | --- |
| `label` | singular, title-cased last segment of the resource name |
| `plural` | `label` pluralized |
| `description` | the item schema's doc comment |
| `icon` | last segment of the resource name |
| `group` | the resource name's prefix before the first `.`; otherwise `general` |
| `order` | unordered (sorted by label within its group) |
| `primary` | first of `name`, `title`, `label`, `hostname`, `id` the item has |
| `columns` | `id`, primary, status field, enum fields, timestamps (at most 6) |
| `sections` | Summary (scalars), one per object/list field, Timestamps |
| `form` | the create body's fields, with `required` and constraints |
| `verbs` | each declared method, plus `watch`, with its required role, step-up and second factor |
| `status` | the first enum field named `status`, `state`, `health`, `phase` or `severity`, each value mapped to a severity |

Field constraints come from the JSON Schema the rules emit: `minimum`,
`maximum`, `minLength`/`minItems`, `maxLength`/`maxItems`, `pattern`,
`format`, and enum `options`.

## Overrides

A resource's item type overrides any convention by extending its schema
with an `x-orca-view` object holding `label`, `plural`, `description`,
`icon`, `group`, `order` or `primary`.

## Role filtering

`GET /v1/views` keeps only the verbs whose role the caller satisfies. A
resource the caller can neither list nor get is dropped; a caller who can
neither create nor patch gets no form.
