use std::collections::{BTreeMap, BTreeSet};

use contract::resource::Method;
use contract::view::{
    FieldConstraints, FieldWidget, NavGroupKey, ResourceView, Severity, StatusMapping, UNORDERED,
    VIEW_EXTENSION, VIEWS_SCHEMA_VERSION, VerbAccess, ViewAction, ViewColumn, ViewField, ViewHints,
    ViewRelated, ViewSection, ViewVerb, ViewsDocument, title_case,
};
use schemars::Schema;
use utils::json::JsonSchemaDoc;

use crate::resource::{
    ID_FIELD, OpenApiDocument, OpenApiOperation, RestRoute, rest_routes, watch_route,
};

const COMPONENTS: &str = "#/components/schemas/";
const PRIMARY_CANDIDATES: [&str; 5] = ["name", "title", "label", "hostname", "id"];
const STATUS_CANDIDATES: [&str; 5] = ["status", "state", "health", "phase", "severity"];
const MAX_COLUMNS: usize = 6;
const V1_PREFIX: &str = "/v1/";

type ComponentSchemas = BTreeMap<String, Schema>;

fn deref<'s>(schemas: &'s ComponentSchemas, value: &'s JsonSchemaDoc) -> &'s JsonSchemaDoc {
    value
        .get("$ref")
        .and_then(JsonSchemaDoc::as_str)
        .and_then(|r| r.strip_prefix(COMPONENTS))
        .and_then(|name| schemas.get(name))
        .map_or(value, Schema::as_value)
}

fn non_null<'s>(schemas: &'s ComponentSchemas, value: &'s JsonSchemaDoc) -> &'s JsonSchemaDoc {
    let value = deref(schemas, value);
    value
        .get("anyOf")
        .or_else(|| value.get("oneOf"))
        .and_then(JsonSchemaDoc::as_array)
        .and_then(|alts| {
            alts.iter()
                .find(|alt| alt.get("type").and_then(JsonSchemaDoc::as_str) != Some("null"))
        })
        .map_or(value, |alt| deref(schemas, alt))
}

#[must_use]
pub fn singular_of(word: &str) -> String {
    let es_plural = [("sses", "ss"), ("xes", "x"), ("shes", "sh"), ("ches", "ch")]
        .iter()
        .find_map(|(suffix, kept)| {
            word.strip_suffix(suffix)
                .map(|stem| format!("{stem}{kept}"))
        });
    word.strip_suffix("ies")
        .map(|stem| format!("{stem}y"))
        .or(es_plural)
        .or_else(|| {
            word.strip_suffix('s')
                .filter(|stem| !stem.ends_with('s'))
                .map(str::to_owned)
        })
        .unwrap_or_else(|| word.to_owned())
}

#[must_use]
pub fn plural_of(label: &str) -> String {
    if label.ends_with('s')
        || label.ends_with('x')
        || label.ends_with("sh")
        || label.ends_with("ch")
    {
        format!("{label}es")
    } else if let Some(stem) = label.strip_suffix('y')
        && !stem.ends_with(['a', 'e', 'i', 'o', 'u'])
    {
        format!("{stem}ies")
    } else {
        format!("{label}s")
    }
}

fn types(value: &JsonSchemaDoc) -> BTreeSet<&str> {
    match value.get("type") {
        Some(JsonSchemaDoc::String(t)) => BTreeSet::from([t.as_str()]),
        Some(JsonSchemaDoc::Array(ts)) => ts.iter().filter_map(JsonSchemaDoc::as_str).collect(),
        _ => BTreeSet::new(),
    }
}

fn options(schemas: &ComponentSchemas, value: &JsonSchemaDoc) -> Vec<String> {
    let value = non_null(schemas, value);
    if let Some(values) = value.get("enum").and_then(JsonSchemaDoc::as_array) {
        return values
            .iter()
            .filter_map(JsonSchemaDoc::as_str)
            .map(str::to_owned)
            .collect();
    }
    value
        .get("oneOf")
        .and_then(JsonSchemaDoc::as_array)
        .map(|alts| {
            alts.iter()
                .filter_map(|alt| alt.get("const").and_then(JsonSchemaDoc::as_str))
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

fn widget(schemas: &ComponentSchemas, value: &JsonSchemaDoc) -> FieldWidget {
    if value.get(contract::SECRET_EXTENSION).is_some() {
        return FieldWidget::Secret;
    }
    let value = non_null(schemas, value);
    if !options(schemas, value).is_empty() {
        return FieldWidget::Select;
    }
    let format = value.get("format").and_then(JsonSchemaDoc::as_str);
    if matches!(format, Some("date-time" | "date")) {
        return FieldWidget::Timestamp;
    }
    let kinds = types(value);
    if kinds.contains("boolean") {
        FieldWidget::Toggle
    } else if kinds.contains("integer") || kinds.contains("number") {
        FieldWidget::Number
    } else if kinds.contains("array") {
        FieldWidget::List
    } else if kinds.contains("object") || value.get("properties").is_some() {
        FieldWidget::Object
    } else {
        FieldWidget::Text
    }
}

fn constraints(schemas: &ComponentSchemas, value: &JsonSchemaDoc) -> FieldConstraints {
    let value = non_null(schemas, value);
    let number = |key: &str| value.get(key).and_then(JsonSchemaDoc::as_f64);
    let count = |key: &str| value.get(key).and_then(JsonSchemaDoc::as_u64);
    FieldConstraints {
        minimum: number("minimum").or_else(|| number("exclusiveMinimum")),
        maximum: number("maximum").or_else(|| number("exclusiveMaximum")),
        min_length: count("minLength"),
        max_length: count("maxLength"),
        min_items: count("minItems"),
        max_items: count("maxItems"),
        pattern: value
            .get("pattern")
            .and_then(JsonSchemaDoc::as_str)
            .map(str::to_owned),
        format: value
            .get("format")
            .and_then(JsonSchemaDoc::as_str)
            .map(str::to_owned),
        options: options(schemas, value),
    }
}

struct Object<'s> {
    properties: Vec<(&'s str, &'s JsonSchemaDoc)>,
    required: BTreeSet<&'s str>,
}

fn object<'s>(schemas: &'s ComponentSchemas, value: &'s JsonSchemaDoc) -> Object<'s> {
    let value = non_null(schemas, value);
    Object {
        properties: value
            .get("properties")
            .and_then(JsonSchemaDoc::as_object)
            .into_iter()
            .flatten()
            .map(|(k, v)| (k.as_str(), v))
            .collect(),
        required: value
            .get("required")
            .and_then(JsonSchemaDoc::as_array)
            .into_iter()
            .flatten()
            .filter_map(JsonSchemaDoc::as_str)
            .collect(),
    }
}

fn field(
    schemas: &ComponentSchemas,
    key: &str,
    value: &JsonSchemaDoc,
    required: bool,
) -> ViewField {
    ViewField {
        key: key.to_owned(),
        title: title_case(key),
        widget: widget(schemas, value),
        required,
        description: non_null(schemas, value)
            .get("description")
            .or_else(|| value.get("description"))
            .and_then(JsonSchemaDoc::as_str)
            .map(str::to_owned),
        constraints: constraints(schemas, value),
    }
}

fn is_timestamp(key: &str) -> bool {
    matches!(
        key,
        "createdAt" | "updatedAt" | "lastSeen" | "lastSeenAt" | "modifiedAt"
    )
}

fn is_scalar(schemas: &ComponentSchemas, value: &JsonSchemaDoc) -> bool {
    match widget(schemas, value) {
        FieldWidget::Number | FieldWidget::Toggle | FieldWidget::Select => true,
        FieldWidget::Text => types(non_null(schemas, value)).contains("string"),
        FieldWidget::Timestamp | FieldWidget::Secret | FieldWidget::List | FieldWidget::Object => {
            false
        }
    }
}

fn variants<'s>(schemas: &'s ComponentSchemas, value: &'s JsonSchemaDoc) -> Vec<Object<'s>> {
    let value = deref(schemas, value);
    value
        .get("anyOf")
        .or_else(|| value.get("oneOf"))
        .and_then(JsonSchemaDoc::as_array)
        .into_iter()
        .flatten()
        .filter(|alt| !types(alt).contains("null"))
        .map(|alt| object(schemas, alt))
        .collect()
}

fn scalar_fields<'s>(
    schemas: &'s ComponentSchemas,
    value: &'s JsonSchemaDoc,
) -> Vec<(&'s str, &'s JsonSchemaDoc)> {
    let mut first = object(schemas, value).properties;
    first.retain(|(_, v)| is_scalar(schemas, v));
    let variants = variants(schemas, value);
    let shared: Vec<_> = first
        .iter()
        .copied()
        .filter(|(key, _)| {
            variants.iter().all(|variant| {
                variant
                    .properties
                    .iter()
                    .any(|(k, v)| k == key && is_scalar(schemas, v))
            })
        })
        .collect();
    if shared.is_empty() { first } else { shared }
}

fn columns(
    schemas: &ComponentSchemas,
    value: &JsonSchemaDoc,
    primary: &str,
    status: Option<&str>,
) -> Vec<ViewColumn> {
    let item = object(schemas, value);
    let column = |key: &str, value: &JsonSchemaDoc| ViewColumn {
        key: key.to_owned(),
        title: title_case(key),
        widget: widget(schemas, value),
        priority: 0,
    };
    let find = |key: &str| item.properties.iter().find(|(k, _)| *k == key);
    let mut picked: Vec<ViewColumn> = Vec::new();
    let mut seen: BTreeSet<String> = BTreeSet::new();
    let mut push = |key: &str, value: &JsonSchemaDoc, picked: &mut Vec<ViewColumn>| {
        if seen.insert(key.to_owned()) {
            picked.push(column(key, value));
        }
    };
    for key in ["id", primary].into_iter().chain(status) {
        if let Some((k, v)) = find(key) {
            push(k, v, &mut picked);
        }
    }
    for (k, v) in &item.properties {
        if matches!(widget(schemas, v), FieldWidget::Select) {
            push(k, v, &mut picked);
        }
    }
    for (k, v) in &item.properties {
        if is_timestamp(k) || matches!(widget(schemas, v), FieldWidget::Timestamp) {
            push(k, v, &mut picked);
        }
    }
    if picked.is_empty() {
        for (k, v) in scalar_fields(schemas, value) {
            push(k, v, &mut picked);
        }
    }
    picked.truncate(MAX_COLUMNS);
    for (priority, column) in (0..).zip(picked.iter_mut()) {
        column.priority = priority;
    }
    picked
}

fn sections(schemas: &ComponentSchemas, item: &Object<'_>) -> Vec<ViewSection> {
    let mut summary = Vec::new();
    let mut nested = Vec::new();
    let mut times = Vec::new();
    for (k, v) in &item.properties {
        match widget(schemas, v) {
            FieldWidget::Object | FieldWidget::List => nested.push((*k).to_owned()),
            FieldWidget::Timestamp => times.push((*k).to_owned()),
            FieldWidget::Text
            | FieldWidget::Number
            | FieldWidget::Toggle
            | FieldWidget::Select
            | FieldWidget::Secret
                if is_timestamp(k) =>
            {
                times.push((*k).to_owned());
            }
            FieldWidget::Text
            | FieldWidget::Number
            | FieldWidget::Toggle
            | FieldWidget::Select
            | FieldWidget::Secret => summary.push((*k).to_owned()),
        }
    }
    let mut out = vec![ViewSection {
        name: "summary".to_owned(),
        title: "Summary".to_owned(),
        fields: summary,
    }];
    out.extend(nested.into_iter().map(|key| ViewSection {
        name: key.clone(),
        title: title_case(&key),
        fields: vec![key],
    }));
    if !times.is_empty() {
        out.push(ViewSection {
            name: "timestamps".to_owned(),
            title: "Timestamps".to_owned(),
            fields: times,
        });
    }
    out.retain(|section| !section.fields.is_empty());
    out
}

fn status(schemas: &ComponentSchemas, item: &Object<'_>) -> Option<StatusMapping> {
    STATUS_CANDIDATES.iter().find_map(|candidate| {
        let (key, value) = item.properties.iter().find(|(k, _)| k == candidate)?;
        let values = options(schemas, value);
        (!values.is_empty()).then(|| StatusMapping {
            field: (*key).to_owned(),
            severities: values
                .into_iter()
                .map(|v| {
                    let severity = Severity::of_status(&v);
                    (v, severity)
                })
                .collect(),
        })
    })
}

fn operation<'d>(route: &RestRoute, doc: &'d OpenApiDocument) -> Option<&'d OpenApiOperation> {
    doc.paths.get(route.path)?.get(route.method.http().as_str())
}

fn primary(item: &Object<'_>) -> String {
    PRIMARY_CANDIDATES
        .iter()
        .find(|c| item.properties.iter().any(|(k, _)| k == *c))
        .map_or_else(|| ID_FIELD.to_owned(), |c| (*c).to_owned())
}

fn response_item<'s>(
    schemas: &'s ComponentSchemas,
    route: &RestRoute,
    doc: &'s OpenApiDocument,
) -> Option<&'s JsonSchemaDoc> {
    let op = operation(route, doc)?;
    let out = deref(
        schemas,
        op.responses
            .get("200")?
            .content
            .values()
            .next()?
            .schema
            .as_value(),
    );
    Some(match route.method {
        Method::List => out
            .get("properties")
            .and_then(|p| p.get("items"))
            .and_then(|items| items.get("items"))
            .map_or(out, |item| deref(schemas, item)),
        Method::Get
        | Method::Create
        | Method::Patch
        | Method::BulkPatch
        | Method::Delete
        | Method::Upsert => out,
    })
}

fn request_body<'s>(
    schemas: &'s ComponentSchemas,
    route: &RestRoute,
    doc: &'s OpenApiDocument,
) -> Option<&'s JsonSchemaDoc> {
    let op = operation(route, doc)?;
    Some(deref(
        schemas,
        op.request_body
            .as_ref()?
            .content
            .values()
            .next()?
            .schema
            .as_value(),
    ))
}

fn overrides(item: &JsonSchemaDoc) -> ViewHints {
    item.get(VIEW_EXTENSION)
        .and_then(|hints| serde_json::from_value(hints.clone()).ok())
        .unwrap_or_default()
}

fn form(schemas: &ComponentSchemas, route: &RestRoute, doc: &OpenApiDocument) -> Vec<ViewField> {
    let Some(body) = request_body(schemas, route, doc) else {
        return Vec::new();
    };
    let body = object(schemas, body);
    body.properties
        .iter()
        .filter(|(k, _)| *k != contract::plan::DRY_RUN_FIELD && !(route.item && *k == ID_FIELD))
        .map(|(k, v)| field(schemas, k, v, body.required.contains(k)))
        .collect()
}

fn forms(
    schemas: &ComponentSchemas,
    routes: &[&RestRoute],
    doc: &OpenApiDocument,
) -> BTreeMap<ViewVerb, Vec<ViewField>> {
    routes
        .iter()
        .filter(|r| matches!(r.method, Method::Create | Method::Patch | Method::Upsert))
        .map(|r| (ViewVerb::of(r.method), form(schemas, r, doc)))
        .filter(|(_, form)| !form.is_empty())
        .collect()
}

fn access(route: &RestRoute) -> VerbAccess {
    VerbAccess {
        role: route.requirement.role.to_owned(),
        step_up: route.needs.step_up,
        second_factor: route.needs.second_factor,
    }
}

struct SubRoute {
    name: String,
    title: String,
    description: Option<String>,
}

fn description(value: &JsonSchemaDoc) -> Option<String> {
    value
        .get("description")
        .and_then(JsonSchemaDoc::as_str)
        .map(str::to_owned)
}

fn sub_route(route: &RestRoute, described_by: Option<&JsonSchemaDoc>) -> SubRoute {
    let name = route.path.rsplit('/').next().unwrap_or(route.path);
    SubRoute {
        name: name.to_owned(),
        title: title_case(name),
        description: described_by.and_then(description),
    }
}

fn plannable(route: &RestRoute, doc: &OpenApiDocument) -> bool {
    operation(route, doc).is_some_and(|op| {
        op.parameters
            .iter()
            .any(|p| p.name == contract::plan::DRY_RUN_FIELD)
    })
}

fn actions(
    schemas: &ComponentSchemas,
    subs: &[&RestRoute],
    doc: &OpenApiDocument,
) -> Vec<ViewAction> {
    let mut actions: Vec<ViewAction> = subs
        .iter()
        .filter(|r| r.method == Method::Create)
        .map(|r| {
            let SubRoute {
                name,
                title,
                description,
            } = sub_route(r, request_body(schemas, r, doc));
            ViewAction {
                name,
                title,
                description,
                path: r.path.to_owned(),
                access: access(r),
                form: form(schemas, r, doc),
                plannable: plannable(r, doc),
            }
        })
        .collect();
    actions.sort_by(|a, b| a.name.cmp(&b.name));
    actions
}

fn related(
    schemas: &ComponentSchemas,
    subs: &[&RestRoute],
    doc: &OpenApiDocument,
) -> Vec<ViewRelated> {
    let empty = JsonSchemaDoc::Object(serde_json::Map::new());
    let mut related: Vec<ViewRelated> = subs
        .iter()
        .filter(|r| matches!(r.method, Method::List | Method::Get))
        .map(|r| {
            let response = response_item(schemas, r, doc);
            let SubRoute {
                name,
                title,
                description,
            } = sub_route(r, response);
            let value = response.unwrap_or(&empty);
            let item = object(schemas, value);
            let many = r.method == Method::List;
            let (columns, sections) = if many {
                let status = status(schemas, &item).map(|s| s.field);
                let columns = columns(schemas, value, &primary(&item), status.as_deref());
                (columns, Vec::new())
            } else {
                (Vec::new(), sections(schemas, &item))
            };
            ViewRelated {
                name,
                title,
                description,
                path: r.path.to_owned(),
                access: access(r),
                many,
                columns,
                sections,
            }
        })
        .collect();
    related.sort_by(|a, b| a.name.cmp(&b.name));
    related
}

fn verbs(routes: &[&RestRoute]) -> BTreeMap<ViewVerb, VerbAccess> {
    let mut verbs: BTreeMap<ViewVerb, VerbAccess> = routes
        .iter()
        .map(|r| (ViewVerb::of(r.method), access(r)))
        .collect();
    if let Some(list) = routes
        .iter()
        .find(|r| r.method == Method::List && watch_route(r.path).is_some())
    {
        verbs.insert(
            ViewVerb::Watch,
            VerbAccess {
                role: list.requirement.role.to_owned(),
                step_up: false,
                second_factor: false,
            },
        );
    }
    verbs
}

fn resource_view(
    resource: &str,
    routes: &[&RestRoute],
    subs: &[&RestRoute],
    doc: &OpenApiDocument,
) -> ResourceView {
    let schemas = &doc.components.schemas;
    let empty = JsonSchemaDoc::Object(serde_json::Map::new());
    let read = routes
        .iter()
        .find(|r| r.method == Method::Get)
        .or_else(|| routes.iter().find(|r| r.method == Method::List));
    let item_value = read
        .and_then(|r| response_item(schemas, r, doc))
        .unwrap_or(&empty);
    let hints = overrides(item_value);
    let item = object(schemas, item_value);
    let last_segment = resource.rsplit('.').next().unwrap_or(resource);
    let label = hints
        .label
        .unwrap_or_else(|| title_case(&singular_of(last_segment)));
    let primary = hints.primary.unwrap_or_else(|| primary(&item));
    let status = status(schemas, &item);
    ResourceView {
        version: VIEWS_SCHEMA_VERSION,
        key: hints.key,
        resource: resource.to_owned(),
        path: format!("{V1_PREFIX}{resource}"),
        plural: hints.plural.unwrap_or_else(|| plural_of(&label)),
        description: hints.description.or_else(|| description(item_value)),
        icon: Some(hints.icon.unwrap_or_else(|| last_segment.to_owned())),
        nav: hints.nav.unwrap_or(true),
        group: hints.group.unwrap_or(NavGroupKey::Operations),
        order: hints.order.unwrap_or(UNORDERED),
        singleton: routes.iter().all(|r| !r.item)
            && !routes.iter().any(|r| r.method == Method::List),
        columns: columns(
            schemas,
            item_value,
            &primary,
            status.as_ref().map(|s| s.field.as_str()),
        ),
        sections: sections(schemas, &item),
        primary,
        forms: forms(schemas, routes, doc),
        verbs: verbs(routes),
        actions: actions(schemas, subs, doc),
        related: related(schemas, subs, doc),
        status,
        label,
    }
}

#[must_use]
pub fn views_of(doc: &OpenApiDocument, routes: &[&RestRoute]) -> ViewsDocument {
    let mut by_resource: BTreeMap<&str, Vec<&RestRoute>> = BTreeMap::new();
    for route in routes {
        by_resource.entry(route.resource).or_default().push(route);
    }
    ViewsDocument::of(by_resource.into_iter().filter_map(|(resource, routes)| {
        let (own, subs): (Vec<&RestRoute>, Vec<&RestRoute>) =
            routes.into_iter().partition(|route| route.is_own());
        (!own.is_empty()).then(|| resource_view(resource, &own, &subs, doc))
    }))
}

#[must_use]
pub fn views(doc: &OpenApiDocument) -> ViewsDocument {
    let routes: Vec<&RestRoute> = rest_routes().collect();
    views_of(doc, &routes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn schema(value: JsonSchemaDoc) -> Schema {
        Schema::try_from(value).expect("schema")
    }

    fn document(item: JsonSchemaDoc) -> OpenApiDocument {
        let mut doc: OpenApiDocument = crate::resource::openapi();
        doc.components
            .schemas
            .insert("Widget".to_owned(), schema(item));
        doc.components.schemas.insert(
            "WidgetDraft".to_owned(),
            schema(json!({
                "type": "object",
                "required": ["name"],
                "properties": {
                    "name": {"type": "string", "minLength": 1, "maxLength": 63, "pattern": "^[a-z]+$"},
                    "replicas": {"type": "integer", "minimum": 1, "maximum": 9},
                    "dryRun": {"type": "boolean"}
                }
            })),
        );
        doc.components.schemas.insert(
            "RestoreDraft".to_owned(),
            schema(json!({
                "type": "object",
                "description": "Which snapshot to restore.",
                "required": ["id", "snapshot"],
                "properties": {
                    "id": {"type": "string"},
                    "snapshot": {"type": "string"}
                }
            })),
        );
        doc.components.schemas.insert(
            "RestorePage".to_owned(),
            schema(json!({
                "type": "object",
                "properties": {"items": {"type": "array", "items": {"$ref": "#/components/schemas/Widget"}}}
            })),
        );
        doc
    }

    fn widget_item(extra: &JsonSchemaDoc) -> JsonSchemaDoc {
        let mut item = json!({
            "type": "object",
            "description": "A widget.",
            "properties": {
                "id": {"type": "string"},
                "name": {"type": "string"},
                "status": {"type": "string", "enum": ["running", "stopped", "failed"]},
                "spec": {"type": "object", "properties": {}},
                "updatedAt": {"type": "string", "format": "date-time"}
            }
        });
        if let (Some(item), Some(extra)) = (item.as_object_mut(), extra.as_object()) {
            item.extend(extra.clone());
        }
        item
    }

    fn widget_document(item: JsonSchemaDoc) -> OpenApiDocument {
        let mut doc = document(item);
        let get = doc
            .paths
            .values()
            .flat_map(|ops| ops.values())
            .next()
            .cloned()
            .expect("an operation to clone");
        let answers = |component: &str| {
            let mut op = get.clone();
            for media in op
                .responses
                .get_mut("200")
                .expect("200")
                .content
                .values_mut()
            {
                media.schema = crate::resource::reference(component);
            }
            op
        };
        let accepts = |body: &str| {
            let mut op = get.clone();
            op.parameters = vec![crate::resource::OpenApiParameter {
                name: contract::plan::DRY_RUN_FIELD.to_owned(),
                location: "query".to_owned(),
                required: false,
                description: None,
                schema: Schema::from(true),
            }];
            op.request_body = Some(crate::resource::OpenApiBody {
                required: true,
                content: BTreeMap::from([(
                    "application/json".to_owned(),
                    crate::resource::OpenApiMedia {
                        schema: crate::resource::reference(body),
                    },
                )]),
            });
            op
        };
        doc.paths.insert(
            "/v1/fleet.widgets".to_owned(),
            BTreeMap::from([("post".to_owned(), accepts("WidgetDraft"))]),
        );
        doc.paths.insert(
            "/v1/fleet.widgets/{id}/restore".to_owned(),
            BTreeMap::from([
                ("post".to_owned(), accepts("RestoreDraft")),
                ("get".to_owned(), answers("RestorePage")),
            ]),
        );
        doc.paths.insert(
            "/v1/fleet.widgets/{id}/manifest".to_owned(),
            BTreeMap::from([("get".to_owned(), answers("Widget"))]),
        );
        doc.paths.insert(
            "/v1/fleet.widgets/{id}".to_owned(),
            BTreeMap::from([
                ("get".to_owned(), answers("Widget")),
                ("patch".to_owned(), accepts("WidgetDraft")),
            ]),
        );
        doc
    }

    fn widget_route(
        tool: &'static str,
        method: Method,
        path: &'static str,
        role: &'static str,
    ) -> RestRoute {
        RestRoute {
            tool,
            resource: "fleet.widgets",
            method,
            path,
            item: path.contains("{id}"),
            requirement: crate::ToolRequirement::new(role, false),
            ..*rest_routes().next().expect("a registered route")
        }
    }

    fn get_route() -> RestRoute {
        widget_route(
            "fleet.widgets.get",
            Method::Get,
            "/v1/fleet.widgets/{id}",
            "read",
        )
    }

    fn create_route() -> RestRoute {
        widget_route(
            "fleet.widgets.create",
            Method::Create,
            "/v1/fleet.widgets",
            "admin",
        )
    }

    fn restore_route() -> RestRoute {
        widget_route(
            "fleet.widgets.restore.create",
            Method::Create,
            "/v1/fleet.widgets/{id}/restore",
            "super-admin",
        )
    }

    fn restores_route() -> RestRoute {
        widget_route(
            "fleet.widgets.restore.list",
            Method::List,
            "/v1/fleet.widgets/{id}/restore",
            "read",
        )
    }

    fn manifest_route() -> RestRoute {
        widget_route(
            "fleet.widgets.manifest.get",
            Method::Get,
            "/v1/fleet.widgets/{id}/manifest",
            "admin",
        )
    }

    fn patch_route() -> RestRoute {
        widget_route(
            "fleet.widgets.patch",
            Method::Patch,
            "/v1/fleet.widgets/{id}",
            "admin",
        )
    }

    fn view_with_subs() -> ResourceView {
        views_of(
            &widget_document(widget_item(&json!({}))),
            &[
                &get_route(),
                &restores_route(),
                &restore_route(),
                &manifest_route(),
            ],
        )
        .views
        .remove("fleet.widgets")
        .expect("widget view")
    }

    fn keys(form: &[ViewField]) -> Vec<&str> {
        form.iter().map(|f| f.key.as_str()).collect()
    }

    fn view_of(item: JsonSchemaDoc) -> ResourceView {
        views_of(&widget_document(item), &[&get_route(), &create_route()])
            .views
            .remove("fleet.widgets")
            .expect("widget view")
    }

    #[test]
    fn a_sub_resource_route_never_shapes_its_parents_view() {
        let doc = widget_document(widget_item(&json!({})));
        let (own, sub) = (create_route(), restore_route());
        let own_first = views_of(&doc, &[&own, &sub]);
        let sub_first = views_of(&doc, &[&sub, &own]);
        assert_eq!(own_first, sub_first);
        let view = &own_first.views["fleet.widgets"];
        assert_eq!(view.verbs[&ViewVerb::Create].role, "admin");
        assert_eq!(keys(&view.forms[&ViewVerb::Create]), ["name", "replicas"]);
    }

    #[test]
    fn a_sub_route_that_posts_and_lists_is_an_action_and_related() {
        let view = view_with_subs();
        assert_eq!(view.path, "/v1/fleet.widgets");
        let [restore] = view.actions.as_slice() else {
            panic!("expected one action, got {:?}", view.actions);
        };
        assert_eq!(restore.name, "restore");
        assert_eq!(restore.title, "Restore");
        assert_eq!(restore.path, "/v1/fleet.widgets/{id}/restore");
        assert_eq!(restore.access.role, "super-admin");
        assert_eq!(keys(&restore.form), ["snapshot"]);
        assert!(restore.plannable);
        assert_eq!(
            restore.description.as_deref(),
            Some("Which snapshot to restore.")
        );
        let [manifest, restores] = view.related.as_slice() else {
            panic!("expected two related entries, got {:?}", view.related);
        };
        assert_eq!(manifest.name, "manifest");
        assert!(!manifest.many && manifest.columns.is_empty() && !manifest.sections.is_empty());
        assert_eq!(restores.name, "restore");
        assert_eq!(restores.path, restore.path);
        assert_eq!(restores.description.as_deref(), Some("A widget."));
        assert!(restores.many && restores.sections.is_empty());
        let columns: Vec<&str> = restores.columns.iter().map(|c| c.key.as_str()).collect();
        assert_eq!(columns, ["id", "name", "status", "updatedAt"]);
    }

    fn column_keys(item: &JsonSchemaDoc) -> Vec<String> {
        columns(&ComponentSchemas::new(), item, "id", None)
            .into_iter()
            .map(|column| column.key)
            .collect()
    }

    #[test]
    fn an_item_with_no_known_field_lists_its_scalars() {
        let item = json!({"type": "object", "properties": {
            "peer": {"type": "string"},
            "token": {"type": "string", "x-orca-secret": true},
            "ports": {"type": "array"},
            "ttl": {"type": ["integer", "null"]},
            "via": {"type": "boolean"}
        }});
        assert_eq!(column_keys(&item), ["peer", "ttl", "via"]);
    }

    #[test]
    fn a_union_lists_the_scalars_its_variants_share_or_its_first_variants() {
        let variant = |fields: &[&str]| {
            let properties: serde_json::Map<String, JsonSchemaDoc> = fields
                .iter()
                .map(|field| ((*field).to_owned(), json!({"type": "string"})))
                .collect();
            json!({"type": "object", "properties": properties})
        };
        let sharing = json!({"anyOf": [variant(&["host", "mode"]), variant(&["mode", "size"])]});
        assert_eq!(column_keys(&sharing), ["mode"]);
        let apart = json!({"anyOf": [variant(&["host", "mode"]), variant(&["size"])]});
        assert_eq!(column_keys(&apart), ["host", "mode"]);
    }

    #[test]
    fn a_role_keeps_only_the_actions_and_related_entries_it_satisfies() {
        let names = |role: &str| {
            let view = view_with_subs().for_role(role).expect("readable");
            let actions: Vec<String> = view.actions.into_iter().map(|a| a.name).collect();
            let related: Vec<String> = view.related.into_iter().map(|r| r.name).collect();
            (actions, related)
        };
        assert_eq!(names("read"), (vec![], vec!["restore".to_owned()]));
        assert_eq!(
            names("super-admin"),
            (
                vec!["restore".to_owned()],
                vec!["manifest".to_owned(), "restore".to_owned()]
            )
        );
    }

    #[test]
    fn a_patch_route_gets_a_form() {
        let doc = widget_document(widget_item(&json!({})));
        let document = views_of(&doc, &[&get_route(), &patch_route()]);
        let view = &document.views["fleet.widgets"];
        assert_eq!(keys(&view.forms[&ViewVerb::Patch]), ["name", "replicas"]);
    }

    #[test]
    fn a_view_out_of_nav_stays_in_views() {
        let document = |nav: bool| {
            let item = widget_item(&json!({VIEW_EXTENSION: {"nav": nav}}));
            views_of(&widget_document(item), &[&get_route()])
        };
        assert_eq!(document(true).nav[0].resources, ["fleet.widgets"]);
        let hidden = document(false);
        assert!(hidden.nav.is_empty());
        assert!(hidden.views.contains_key("fleet.widgets"));
    }

    #[test]
    fn nav_orders_declared_views_first_then_the_rest_by_label() {
        let named = |resource: &str, group: NavGroupKey, order: u32| ResourceView {
            resource: resource.to_owned(),
            label: title_case(resource),
            group,
            order,
            ..view_of(widget_item(&json!({})))
        };
        let document = ViewsDocument::of([
            named("zebra", NavGroupKey::Operations, UNORDERED),
            named("apple", NavGroupKey::Operations, UNORDERED),
            named("plugins", NavGroupKey::Operations, 1),
            named("mounts", NavGroupKey::Storage, 2),
        ]);
        let groups: Vec<(NavGroupKey, &str, Vec<&str>)> = document
            .nav
            .iter()
            .map(|g| {
                (
                    g.name,
                    g.title.as_str(),
                    g.resources.iter().map(String::as_str).collect(),
                )
            })
            .collect();
        assert_eq!(
            groups,
            [
                (NavGroupKey::Storage, "Storage", vec!["mounts"]),
                (
                    NavGroupKey::Operations,
                    "Operations",
                    vec!["plugins", "apple", "zebra"]
                ),
            ]
        );
    }

    #[test]
    fn hints_declared_on_a_type_reach_its_schema() {
        #[orca_macros::object(view(group = Storage, order = 3, plural = "Gadgetry"))]
        struct Gadget {
            id: String,
        }
        let gadget = Gadget {
            id: "g1".to_owned(),
        };
        assert_eq!(gadget.id, "g1");
        assert_eq!(
            overrides(schemars::schema_for!(Gadget).as_value()),
            ViewHints {
                group: Some(NavGroupKey::Storage),
                order: Some(3),
                plural: Some("Gadgetry".to_owned()),
                ..ViewHints::default()
            }
        );
    }

    #[test]
    fn a_resource_without_own_routes_has_no_view() {
        let doc = widget_document(widget_item(&json!({})));
        assert!(views_of(&doc, &[&restore_route()]).views.is_empty());
    }

    #[test]
    fn a_resource_with_no_overrides_gets_its_view_by_convention() {
        let view = view_of(widget_item(&json!({})));
        assert_eq!(view.label, "Widget");
        assert_eq!(view.plural, "Widgets");
        assert_eq!(view.group, NavGroupKey::Operations);
        assert_eq!(view.order, UNORDERED);
        assert!(view.nav);
        assert_eq!(view.icon.as_deref(), Some("widgets"));
        assert_eq!(view.primary, "name");
        assert_eq!(view.description.as_deref(), Some("A widget."));
        let columns: Vec<&str> = view.columns.iter().map(|c| c.key.as_str()).collect();
        assert_eq!(columns, ["id", "name", "status", "updatedAt"]);
        let sections: Vec<&str> = view.sections.iter().map(|s| s.title.as_str()).collect();
        assert_eq!(sections, ["Summary", "Spec", "Timestamps"]);
        let status = view.status.expect("status mapping");
        assert_eq!(status.severities["running"], Severity::Ok);
        assert_eq!(status.severities["failed"], Severity::Critical);
        assert_eq!(view.verbs[&ViewVerb::Get].role, "read");
        assert_eq!(view.verbs[&ViewVerb::Create].role, "admin");
        let create = &view.forms[&ViewVerb::Create];
        let name = create.iter().find(|f| f.key == "name").expect("name field");
        assert!(name.required);
        assert_eq!(name.constraints.max_length, Some(63));
        assert_eq!(name.constraints.pattern.as_deref(), Some("^[a-z]+$"));
        let replicas = create
            .iter()
            .find(|f| f.key == "replicas")
            .expect("replicas");
        assert_eq!(replicas.widget, FieldWidget::Number);
        assert_eq!(replicas.constraints.maximum, Some(9.0));
        assert!(create.iter().all(|f| f.key != "dryRun"));
    }

    #[test]
    fn object_overrides_replace_the_conventions() {
        let view = view_of(widget_item(&json!({
            VIEW_EXTENSION: {"label": "Gadget", "icon": "cog", "group": "storage", "order": 2, "primary": "id"}
        })));
        assert_eq!(view.label, "Gadget");
        assert_eq!(view.plural, "Gadgets");
        assert_eq!(view.icon.as_deref(), Some("cog"));
        assert_eq!(view.group, NavGroupKey::Storage);
        assert_eq!(view.order, 2);
        assert_eq!(view.primary, "id");
    }

    #[test]
    fn role_filtering_drops_verbs_and_unreadable_resources() {
        let view = view_of(widget_item(&json!({})));
        let reader = view.clone().for_role("read").expect("readable");
        assert!(!reader.verbs.contains_key(&ViewVerb::Create));
        assert!(reader.forms.is_empty());
        assert!(
            view.clone()
                .for_role("admin")
                .is_some_and(|v| !v.forms.is_empty())
        );
        assert!(view.for_role("").is_none());
    }

    #[test]
    fn labels_and_plurals_follow_the_type_name() {
        assert_eq!(plural_of("Policy"), "Policies");
        assert_eq!(plural_of("Key"), "Keys");
        assert_eq!(singular_of("policies"), "policy");
        assert_eq!(singular_of("boxes"), "box");
        assert_eq!(singular_of("widgets"), "widget");
    }
}
