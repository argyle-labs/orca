use std::collections::{BTreeMap, BTreeSet};

use contract::resource::Method;
use contract::view::{
    FieldConstraints, FieldWidget, ResourceView, Severity, StatusMapping, VIEW_EXTENSION,
    VIEWS_SCHEMA_VERSION, VerbAccess, ViewColumn, ViewField, ViewSection, ViewVerb, ViewsDocument,
};
use schemars::Schema;
use utils::json::JsonSchemaDoc;

use crate::resource::{RestRoute, rest_routes, watch_route};

const COMPONENTS: &str = "#/components/schemas/";
const PRIMARY_CANDIDATES: [&str; 5] = ["name", "title", "label", "hostname", "id"];
const STATUS_CANDIDATES: [&str; 5] = ["status", "state", "health", "phase", "severity"];
const MAX_COLUMNS: usize = 6;
const DEFAULT_GROUP: &str = "general";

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

fn words(key: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut current = String::new();
    for ch in key.chars() {
        if ch == '_' || ch == '-' || ch == '.' || ch == ' ' {
            if !current.is_empty() {
                out.push(std::mem::take(&mut current));
            }
        } else if ch.is_uppercase() && !current.is_empty() {
            out.push(std::mem::take(&mut current));
            current.extend(ch.to_lowercase());
        } else {
            current.extend(ch.to_lowercase());
        }
    }
    if !current.is_empty() {
        out.push(current);
    }
    out
}

#[must_use]
pub fn title_case(key: &str) -> String {
    words(key)
        .into_iter()
        .map(|word| {
            let mut chars = word.chars();
            chars.next().map_or_else(String::new, |first| {
                first.to_uppercase().chain(chars).collect()
            })
        })
        .collect::<Vec<_>>()
        .join(" ")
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

fn columns(
    schemas: &ComponentSchemas,
    item: &Object<'_>,
    primary: &str,
    status: Option<&str>,
) -> Vec<ViewColumn> {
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

fn response_item<'s>(
    schemas: &'s ComponentSchemas,
    route: &RestRoute,
    doc: &'s crate::resource::OpenApiDocument,
) -> Option<&'s JsonSchemaDoc> {
    let op = doc
        .paths
        .get(route.path)?
        .get(route.method.http().as_str())?;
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
    doc: &'s crate::resource::OpenApiDocument,
) -> Option<&'s JsonSchemaDoc> {
    let op = doc
        .paths
        .get(route.path)?
        .get(route.method.http().as_str())?;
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

fn overrides(item: &JsonSchemaDoc) -> serde_json::Map<String, JsonSchemaDoc> {
    item.get(VIEW_EXTENSION)
        .and_then(JsonSchemaDoc::as_object)
        .cloned()
        .unwrap_or_default()
}

fn text(over: &serde_json::Map<String, JsonSchemaDoc>, key: &str) -> Option<String> {
    over.get(key)
        .and_then(JsonSchemaDoc::as_str)
        .map(str::to_owned)
}

fn forms(
    schemas: &ComponentSchemas,
    routes: &[&RestRoute],
    doc: &crate::resource::OpenApiDocument,
) -> BTreeMap<ViewVerb, Vec<ViewField>> {
    let form: Vec<ViewField> = routes
        .iter()
        .find(|r| r.method == Method::Create)
        .and_then(|r| request_body(schemas, r, doc))
        .map(|body| {
            let body = object(schemas, body);
            body.properties
                .iter()
                .filter(|(k, _)| *k != contract::plan::DRY_RUN_FIELD)
                .map(|(k, v)| field(schemas, k, v, body.required.contains(k)))
                .collect()
        })
        .unwrap_or_default();
    (!form.is_empty())
        .then_some((ViewVerb::Create, form))
        .into_iter()
        .collect()
}

fn verbs(routes: &[&RestRoute]) -> BTreeMap<ViewVerb, VerbAccess> {
    let mut verbs: BTreeMap<ViewVerb, VerbAccess> = routes
        .iter()
        .map(|r| {
            (
                ViewVerb::of(r.method),
                VerbAccess {
                    role: r.requirement.role.to_owned(),
                    step_up: r.needs.step_up,
                    second_factor: r.needs.second_factor,
                },
            )
        })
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
    doc: &crate::resource::OpenApiDocument,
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
    let over = overrides(item_value);
    let item = object(schemas, item_value);
    let label = text(&over, "label").unwrap_or_else(|| {
        title_case(&singular_of(
            resource.rsplit('.').next().unwrap_or(resource),
        ))
    });
    let primary = text(&over, "primary").unwrap_or_else(|| {
        PRIMARY_CANDIDATES
            .iter()
            .find(|c| item.properties.iter().any(|(k, _)| k == *c))
            .map_or_else(|| "id".to_owned(), |c| (*c).to_owned())
    });
    let status = status(schemas, &item);
    let forms = forms(schemas, routes, doc);
    let verbs = verbs(routes);
    ResourceView {
        version: VIEWS_SCHEMA_VERSION,
        key: text(&over, "key"),
        resource: resource.to_owned(),
        plural: text(&over, "plural").unwrap_or_else(|| plural_of(&label)),
        description: text(&over, "description").or_else(|| {
            item_value
                .get("description")
                .and_then(JsonSchemaDoc::as_str)
                .map(str::to_owned)
        }),
        icon: Some(text(&over, "icon").unwrap_or_else(|| {
            resource
                .split('.')
                .next_back()
                .unwrap_or(resource)
                .to_owned()
        })),
        group: text(&over, "group").unwrap_or_else(|| {
            resource
                .split_once('.')
                .map_or_else(|| DEFAULT_GROUP.to_owned(), |(group, _)| group.to_owned())
        }),
        order: over
            .get("order")
            .and_then(JsonSchemaDoc::as_u64)
            .and_then(|o| u32::try_from(o).ok())
            .unwrap_or(u32::MAX),
        singleton: routes.iter().all(|r| !r.item)
            && !routes.iter().any(|r| r.method == Method::List),
        columns: columns(
            schemas,
            &item,
            &primary,
            status.as_ref().map(|s| s.field.as_str()),
        ),
        sections: sections(schemas, &item),
        primary,
        forms,
        verbs,
        status,
        label,
    }
}

#[must_use]
pub fn views_of(doc: &crate::resource::OpenApiDocument, routes: &[&RestRoute]) -> ViewsDocument {
    let mut by_resource: BTreeMap<&str, Vec<&RestRoute>> = BTreeMap::new();
    for route in routes.iter().filter(|route| route.is_own()) {
        by_resource.entry(route.resource).or_default().push(route);
    }
    ViewsDocument::of(
        by_resource
            .into_iter()
            .map(|(resource, routes)| resource_view(resource, &routes, doc)),
    )
}

#[must_use]
pub fn views(doc: &crate::resource::OpenApiDocument) -> ViewsDocument {
    let routes: Vec<&RestRoute> = rest_routes().collect();
    views_of(doc, &routes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use contract::view::ViewVerb;
    use serde_json::json;

    fn schema(value: JsonSchemaDoc) -> Schema {
        Schema::try_from(value).expect("schema")
    }

    fn document(item: JsonSchemaDoc) -> crate::resource::OpenApiDocument {
        let mut doc: crate::resource::OpenApiDocument = crate::resource::openapi();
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

    fn widget_document(item: JsonSchemaDoc) -> crate::resource::OpenApiDocument {
        let mut doc = document(item);
        let get = doc
            .paths
            .values()
            .flat_map(|ops| ops.values())
            .next()
            .cloned()
            .expect("an operation to clone");
        let mut get_op = get.clone();
        get_op
            .responses
            .get_mut("200")
            .expect("200")
            .content
            .values_mut()
            .for_each(|m| {
                m.schema = crate::resource::reference("Widget");
            });
        let create_op = |body: &str| {
            let mut op = get.clone();
            op.request_body = Some(crate::resource::OpenApiBody {
                required: true,
                content: BTreeMap::from([(
                    "application/json".to_owned(),
                    crate::resource::OpenApiMedia {
                        schema: crate::resource::reference(body),
                    },
                )]),
            });
            BTreeMap::from([("post".to_owned(), op)])
        };
        doc.paths
            .insert("/v1/fleet.widgets".to_owned(), create_op("WidgetDraft"));
        doc.paths.insert(
            "/v1/fleet.widgets/{id}/restore".to_owned(),
            create_op("Widget"),
        );
        doc.paths.insert(
            "/v1/fleet.widgets/{id}".to_owned(),
            BTreeMap::from([("get".to_owned(), get_op)]),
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
            "write",
        )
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
        let form: Vec<&str> = view.forms[&ViewVerb::Create]
            .iter()
            .map(|f| f.key.as_str())
            .collect();
        assert_eq!(form, ["name", "replicas"]);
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
        assert_eq!(view.group, "fleet");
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
            VIEW_EXTENSION: {"label": "Gadget", "icon": "cog", "group": "tools", "order": 2, "primary": "id"}
        })));
        assert_eq!(view.label, "Gadget");
        assert_eq!(view.plural, "Gadgets");
        assert_eq!(view.icon.as_deref(), Some("cog"));
        assert_eq!(view.group, "tools");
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
        assert_eq!(title_case("serviceInstance"), "Service Instance");
        assert_eq!(plural_of("Policy"), "Policies");
        assert_eq!(plural_of("Key"), "Keys");
        assert_eq!(singular_of("policies"), "policy");
        assert_eq!(singular_of("boxes"), "box");
        assert_eq!(singular_of("widgets"), "widget");
    }
}
