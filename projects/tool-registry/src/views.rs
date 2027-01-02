use std::collections::{BTreeMap, BTreeSet};

use contract::resource::Method;
use contract::view::{
    FieldConstraints, FieldWidget, NavGroupKey, ResourceView, Severity, StatusMapping, UNORDERED,
    VIEW_EXTENSION, VIEWS_SCHEMA_VERSION, VerbAccess, ViewAction, ViewColumn, ViewDetail,
    ViewField, ViewHints, ViewRelated, ViewSection, ViewVerb, ViewsDocument, title_case,
};
use schemars::Schema;
use utils::extension::REF_EXTENSION;
use utils::json::JsonSchemaDoc;

use crate::resource::{
    ID_FIELD, OpenApiDocument, OpenApiOperation, RestRoute, rest_routes, watch_route,
};

const COMPONENTS: &str = "#/components/schemas/";
const PRIMARY_CANDIDATES: [&str; 11] = [
    "name",
    "displayName",
    "display_name",
    "label",
    "title",
    "hostname",
    "username",
    "domain",
    "host",
    "target",
    "repository",
];
const STATUS_CANDIDATES: [&str; 5] = ["status", "state", "health", "phase", "severity"];
const STATUS_HOLDERS: [&str; 3] = ["health", "status", "observed"];
const FREE_TEXT: [&str; 6] = [
    "description",
    "definition",
    "body",
    "detail",
    "note",
    "notes",
];
const ROW_REVISIONS: [&str; 3] = ["version", "revision", "generation"];
const MIN_COLUMNS: usize = 3;
const MAX_COLUMNS: usize = 6;
const MAX_DEPTH: usize = 3;
const V1_PREFIX: &str = "/v1/";
const SORT_PARAMETER: &str = "sort";

type ComponentSchemas = BTreeMap<String, Schema>;

fn deref<'s>(schemas: &'s ComponentSchemas, value: &'s JsonSchemaDoc) -> &'s JsonSchemaDoc {
    value
        .get("$ref")
        .and_then(JsonSchemaDoc::as_str)
        .and_then(|r| r.strip_prefix(COMPONENTS))
        .and_then(|name| schemas.get(name))
        .map_or(value, Schema::as_value)
}

fn alternatives(value: &JsonSchemaDoc) -> impl Iterator<Item = &JsonSchemaDoc> {
    value
        .get("anyOf")
        .or_else(|| value.get("oneOf"))
        .and_then(JsonSchemaDoc::as_array)
        .into_iter()
        .flatten()
        .filter(|alt| alt.get("type").and_then(JsonSchemaDoc::as_str) != Some("null"))
}

fn non_null<'s>(schemas: &'s ComponentSchemas, value: &'s JsonSchemaDoc) -> &'s JsonSchemaDoc {
    let value = deref(schemas, value);
    alternatives(value)
        .next()
        .filter(|alt| alt.get("const").is_none() && alt.get("enum").is_none())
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
    let value = deref(schemas, value);
    if let Some(values) = value.get("enum").and_then(JsonSchemaDoc::as_array) {
        return values
            .iter()
            .filter_map(JsonSchemaDoc::as_str)
            .map(str::to_owned)
            .collect();
    }
    if let Some(only) = value.get("const").and_then(JsonSchemaDoc::as_str) {
        return vec![only.to_owned()];
    }
    let alternatives: Vec<Vec<String>> = alternatives(value)
        .map(|alt| options(schemas, alt))
        .collect();
    if alternatives.iter().any(Vec::is_empty) {
        return Vec::new();
    }
    alternatives.concat()
}

fn widget(schemas: &ComponentSchemas, value: &JsonSchemaDoc) -> FieldWidget {
    if value.get(contract::SECRET_EXTENSION).is_some() {
        return FieldWidget::Secret;
    }
    if !options(schemas, value).is_empty() {
        return FieldWidget::Select;
    }
    let value = non_null(schemas, value);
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

fn field_widget(schemas: &ComponentSchemas, key: &str, value: &JsonSchemaDoc) -> FieldWidget {
    let widget = widget(schemas, value);
    let counts_bytes = key.ends_with("Bytes") || key.ends_with("_bytes");
    if widget == FieldWidget::Number
        && counts_bytes
        && types(non_null(schemas, value)).contains("integer")
    {
        FieldWidget::Bytes
    } else {
        widget
    }
}

fn constraints(schemas: &ComponentSchemas, value: &JsonSchemaDoc) -> FieldConstraints {
    let options = options(schemas, value);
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
        options,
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

struct Shapes<'s> {
    schemas: &'s ComponentSchemas,
    by_singular: BTreeMap<String, Option<&'s str>>,
}

fn compact(name: &str) -> String {
    name.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

fn last_segment(resource: &str) -> &str {
    resource.rsplit('.').next().unwrap_or(resource)
}

fn reference_stem(key: &str) -> Option<&str> {
    key.strip_suffix("Id").or_else(|| key.strip_suffix("_id"))
}

impl<'s> Shapes<'s> {
    fn new(schemas: &'s ComponentSchemas, resources: impl IntoIterator<Item = &'s str>) -> Self {
        let mut by_singular = BTreeMap::new();
        for resource in resources {
            by_singular
                .entry(compact(&singular_of(last_segment(resource))))
                .and_modify(|only| *only = None)
                .or_insert(Some(resource));
        }
        Self {
            schemas,
            by_singular,
        }
    }

    fn items(&self, value: &'s JsonSchemaDoc) -> Option<&'s JsonSchemaDoc> {
        non_null(self.schemas, value).get("items")
    }

    fn reference(&self, key: &str, value: &'s JsonSchemaDoc) -> Option<String> {
        let declared = [Some(value), self.items(value)]
            .into_iter()
            .flatten()
            .find_map(|value| {
                value
                    .get(REF_EXTENSION)
                    .or_else(|| non_null(self.schemas, value).get(REF_EXTENSION))
                    .and_then(JsonSchemaDoc::as_str)
            });
        let singular = declared.or_else(|| reference_stem(key))?;
        self.by_singular
            .get(&compact(singular))
            .copied()
            .flatten()
            .map(str::to_owned)
    }

    fn nested(
        &self,
        value: &'s JsonSchemaDoc,
        trail: &[&'s JsonSchemaDoc],
    ) -> Option<(Object<'s>, Vec<&'s JsonSchemaDoc>)> {
        let holder = if widget(self.schemas, value) == FieldWidget::List {
            self.items(value)?
        } else {
            value
        };
        if widget(self.schemas, holder) != FieldWidget::Object {
            return None;
        }
        let shape = non_null(self.schemas, holder);
        let repeats = trail.iter().any(|seen| std::ptr::eq(*seen, shape));
        (trail.len() < MAX_DEPTH && !repeats).then(|| {
            (
                object(self.schemas, shape),
                trail.iter().copied().chain([shape]).collect(),
            )
        })
    }

    fn field(
        &self,
        key: &str,
        value: &'s JsonSchemaDoc,
        required: bool,
        trail: &[&'s JsonSchemaDoc],
    ) -> ViewField {
        let widget_of = |value| widget(self.schemas, value);
        let scalar_item = self
            .items(value)
            .filter(|item| widget_of(item) != FieldWidget::Object);
        let mut constraints = constraints(self.schemas, value);
        if let Some(item) = scalar_item {
            constraints.options = options(self.schemas, item);
        }
        ViewField {
            key: key.to_owned(),
            title: title_case(key),
            widget: field_widget(self.schemas, key, value),
            required,
            description: description(non_null(self.schemas, value)).or_else(|| description(value)),
            constraints,
            fields: self
                .nested(value, trail)
                .map(|(object, trail)| {
                    object
                        .properties
                        .iter()
                        .map(|(k, v)| self.field(k, v, object.required.contains(k), &trail))
                        .collect()
                })
                .unwrap_or_default(),
            item: scalar_item.map(widget_of),
            reference: self.reference(key, value),
        }
    }

    fn detail(
        &self,
        key: &str,
        value: &'s JsonSchemaDoc,
        trail: &[&'s JsonSchemaDoc],
    ) -> ViewDetail {
        ViewDetail {
            key: key.to_owned(),
            title: title_case(key),
            widget: field_widget(self.schemas, key, value),
            reference: self.reference(key, value),
            fields: self
                .nested(value, trail)
                .map(|(object, trail)| {
                    object
                        .properties
                        .iter()
                        .map(|(k, v)| self.detail(k, v, &trail))
                        .collect()
                })
                .unwrap_or_default(),
        }
    }
}

fn is_timestamp(key: &str) -> bool {
    key.ends_with("At") || key.ends_with("_at") || matches!(key, "lastSeen" | "last_seen")
}

fn is_listable(schemas: &ComponentSchemas, key: &str, value: &JsonSchemaDoc) -> bool {
    match widget(schemas, value) {
        FieldWidget::Number | FieldWidget::Bytes => !ROW_REVISIONS.contains(&key),
        FieldWidget::Toggle | FieldWidget::Select | FieldWidget::Timestamp => true,
        FieldWidget::Text => {
            types(non_null(schemas, value)).contains("string") && !FREE_TEXT.contains(&key)
        }
        FieldWidget::Secret | FieldWidget::List | FieldWidget::Object => false,
    }
}

fn listed_fields<'s>(
    schemas: &'s ComponentSchemas,
    value: &'s JsonSchemaDoc,
) -> Vec<(&'s str, &'s JsonSchemaDoc)> {
    let first = object(schemas, value).properties;
    let variants: Vec<Object<'s>> = alternatives(deref(schemas, value))
        .map(|alt| object(schemas, alt))
        .collect();
    if variants.len() < 2 {
        return first;
    }
    let shared: Vec<_> = first
        .iter()
        .copied()
        .filter(|(key, _)| {
            variants.iter().all(|variant| {
                variant
                    .properties
                    .iter()
                    .any(|(k, v)| k == key && is_listable(schemas, k, v))
            })
        })
        .collect();
    if shared.is_empty() { first } else { shared }
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum ColumnRank {
    Primary,
    Status,
    Choice,
    ReferenceName,
    Toggle,
    Scalar,
    Id,
    Timestamp,
}

struct ColumnCandidate<'s> {
    rank: ColumnRank,
    key: String,
    name: &'s str,
    value: &'s JsonSchemaDoc,
}

fn is_name_of(name: &str, id: &str) -> bool {
    reference_stem(id).is_some_and(|stem| {
        name.strip_prefix(stem)
            .is_some_and(|rest| matches!(rest, "Name" | "_name"))
    })
}

fn rank(
    schemas: &ComponentSchemas,
    fields: &[(&str, &JsonSchemaDoc)],
    key: &str,
    value: &JsonSchemaDoc,
) -> ColumnRank {
    let widget = widget(schemas, value);
    if is_timestamp(key) || widget == FieldWidget::Timestamp {
        ColumnRank::Timestamp
    } else if widget == FieldWidget::Select {
        ColumnRank::Choice
    } else if widget == FieldWidget::Toggle {
        ColumnRank::Toggle
    } else if fields.iter().any(|(id, _)| is_name_of(key, id)) {
        ColumnRank::ReferenceName
    } else if reference_stem(key).is_some() {
        ColumnRank::Id
    } else {
        ColumnRank::Scalar
    }
}

fn candidates<'s>(
    schemas: &'s ComponentSchemas,
    parent: Option<&str>,
    fields: &[(&'s str, &'s JsonSchemaDoc)],
) -> Vec<ColumnCandidate<'s>> {
    fields
        .iter()
        .filter(|(key, value)| {
            is_listable(schemas, key, value)
                && !fields.iter().any(|(name, _)| is_name_of(name, key))
        })
        .map(|(name, value)| ColumnCandidate {
            rank: rank(schemas, fields, name, value),
            key: parent.map_or_else(|| (*name).to_owned(), |parent| format!("{parent}.{name}")),
            name,
            value,
        })
        .collect()
}

fn nested_candidates<'s>(
    schemas: &'s ComponentSchemas,
    fields: &[(&'s str, &'s JsonSchemaDoc)],
) -> Vec<ColumnCandidate<'s>> {
    let mut nested: Vec<ColumnCandidate<'s>> = fields
        .iter()
        .filter(|(_, value)| widget(schemas, value) == FieldWidget::Object)
        .flat_map(|(key, value)| candidates(schemas, Some(key), &object(schemas, value).properties))
        .filter(|candidate| candidate.name != ID_FIELD)
        .collect();
    nested.sort_by_key(|candidate| candidate.rank);
    nested
}

fn candidate_at<'s>(
    schemas: &'s ComponentSchemas,
    fields: &[(&'s str, &'s JsonSchemaDoc)],
    path: &str,
) -> Option<ColumnCandidate<'s>> {
    let (holder, rest) = path
        .split_once('.')
        .map_or((path, None), |(holder, rest)| (holder, Some(rest)));
    let (name, value) = *fields.iter().find(|(key, _)| *key == holder)?;
    let (name, value) = match rest {
        None => (name, value),
        Some(rest) => {
            let inner = object(schemas, value).properties;
            let found = candidate_at(schemas, &inner, rest)?;
            (found.name, found.value)
        }
    };
    Some(ColumnCandidate {
        rank: ColumnRank::Scalar,
        key: path.to_owned(),
        name,
        value,
    })
}

fn ranked_columns<'s>(
    schemas: &'s ComponentSchemas,
    fields: &[(&'s str, &'s JsonSchemaDoc)],
    primary: &str,
    status: Option<&str>,
) -> Vec<ColumnCandidate<'s>> {
    let mut picked = candidates(schemas, None, fields);
    picked.retain(|candidate| candidate.key != ID_FIELD || primary == ID_FIELD);
    let (mut shown, mut nested): (Vec<_>, Vec<_>) = nested_candidates(schemas, fields)
        .into_iter()
        .partition(|candidate| Some(candidate.key.as_str()) == status);
    picked.append(&mut shown);
    nested.truncate(MIN_COLUMNS.saturating_sub(picked.len()));
    picked.append(&mut nested);
    for candidate in &mut picked {
        if candidate.key == primary {
            candidate.rank = ColumnRank::Primary;
        } else if Some(candidate.key.as_str()) == status {
            candidate.rank = ColumnRank::Status;
        }
    }
    picked.sort_by_key(|candidate| candidate.rank);
    picked.truncate(MAX_COLUMNS);
    picked
}

struct ColumnChoice<'c> {
    primary: &'c str,
    status: Option<&'c str>,
    declared: Option<&'c [String]>,
    sort_keys: &'c [String],
}

fn columns(
    shapes: &Shapes<'_>,
    value: &JsonSchemaDoc,
    choice: &ColumnChoice<'_>,
) -> Vec<ViewColumn> {
    let schemas = shapes.schemas;
    let fields = listed_fields(schemas, value);
    let picked = choice.declared.map_or_else(
        || ranked_columns(schemas, &fields, choice.primary, choice.status),
        |declared| {
            declared
                .iter()
                .filter_map(|path| candidate_at(schemas, &fields, path))
                .collect()
        },
    );
    (0..)
        .zip(picked)
        .map(|(priority, candidate)| ViewColumn {
            title: title_case(&candidate.key),
            widget: field_widget(schemas, candidate.name, candidate.value),
            priority,
            sortable: choice.sort_keys.contains(&candidate.key),
            reference: shapes.reference(candidate.name, candidate.value),
            key: candidate.key,
        })
        .collect()
}

fn sort_keys(schemas: &ComponentSchemas, route: &RestRoute, doc: &OpenApiDocument) -> Vec<String> {
    operation(route, doc)
        .and_then(|op| op.parameters.iter().find(|p| p.name == SORT_PARAMETER))
        .and_then(|sort| {
            object(schemas, sort.schema.as_value())
                .properties
                .into_iter()
                .find(|(key, _)| *key == "key")
        })
        .map(|(_, key)| options(schemas, key))
        .unwrap_or_default()
}

fn object_section(detail: ViewDetail) -> ViewSection {
    let ViewDetail {
        key,
        title,
        widget,
        reference,
        fields,
    } = detail;
    let fields = if widget == FieldWidget::Object && !fields.is_empty() {
        fields
            .into_iter()
            .map(|field| ViewDetail {
                key: format!("{key}.{}", field.key),
                ..field
            })
            .collect()
    } else {
        vec![ViewDetail {
            key: key.clone(),
            title: title.clone(),
            widget,
            reference,
            fields,
        }]
    };
    ViewSection {
        name: key,
        title,
        fields,
    }
}

fn sections<'s>(shapes: &Shapes<'s>, value: &'s JsonSchemaDoc) -> Vec<ViewSection> {
    let mut summary = Vec::new();
    let mut nested = Vec::new();
    let mut times = Vec::new();
    let trail = [non_null(shapes.schemas, value)];
    for (k, v) in object(shapes.schemas, value).properties {
        let detail = shapes.detail(k, v, &trail);
        match detail.widget {
            FieldWidget::Object | FieldWidget::List => nested.push(detail),
            FieldWidget::Timestamp => times.push(detail),
            FieldWidget::Text
            | FieldWidget::Number
            | FieldWidget::Bytes
            | FieldWidget::Toggle
            | FieldWidget::Select
            | FieldWidget::Secret => {
                if is_timestamp(k) {
                    times.push(detail);
                } else {
                    summary.push(detail);
                }
            }
        }
    }
    let mut out = vec![ViewSection {
        name: "summary".to_owned(),
        title: "Summary".to_owned(),
        fields: summary,
    }];
    out.extend(nested.into_iter().map(object_section));
    out.push(ViewSection {
        name: "timestamps".to_owned(),
        title: "Timestamps".to_owned(),
        fields: times,
    });
    out.retain(|section| !section.fields.is_empty());
    out
}

fn status_mapping(field: String, values: Vec<String>) -> Option<StatusMapping> {
    (!values.is_empty()).then(|| StatusMapping {
        field,
        severities: values
            .into_iter()
            .map(|value| {
                let severity = Severity::of_status(&value);
                (value, severity)
            })
            .collect(),
    })
}

fn status_at(schemas: &ComponentSchemas, item: &Object<'_>, field: &str) -> Option<StatusMapping> {
    let find = |item: &Object<'_>, key: &str| {
        item.properties
            .iter()
            .find(|(k, _)| *k == key)
            .map(|(_, value)| options(schemas, value))
    };
    let values = match field.split_once('.') {
        Some((holder, key)) => {
            let (_, value) = item.properties.iter().find(|(k, _)| *k == holder)?;
            find(&object(schemas, value), key)
        }
        None => find(item, field),
    };
    status_mapping(field.to_owned(), values?)
}

fn status(schemas: &ComponentSchemas, item: &Object<'_>) -> Option<StatusMapping> {
    let status_of = |item: &Object<'_>| {
        STATUS_CANDIDATES.iter().find_map(|candidate| {
            let (key, value) = item.properties.iter().find(|(k, _)| k == candidate)?;
            status_mapping((*key).to_owned(), options(schemas, value))
        })
    };
    status_of(item).or_else(|| {
        STATUS_HOLDERS.iter().find_map(|holder| {
            let (_, value) = item.properties.iter().find(|(k, _)| k == holder)?;
            let held = object(schemas, value);
            let mapping = status_of(&held).or_else(|| {
                held.properties.iter().find_map(|(key, value)| {
                    status_mapping((*key).to_owned(), options(schemas, value))
                })
            })?;
            Some(StatusMapping {
                field: format!("{holder}.{}", mapping.field),
                ..mapping
            })
        })
    })
}

fn operation<'d>(route: &RestRoute, doc: &'d OpenApiDocument) -> Option<&'d OpenApiOperation> {
    doc.paths.get(route.path)?.get(route.method.http().as_str())
}

fn primary(schemas: &ComponentSchemas, item: &Object<'_>) -> String {
    PRIMARY_CANDIDATES
        .iter()
        .find(|candidate| {
            item.properties
                .iter()
                .any(|(key, value)| key == *candidate && is_listable(schemas, key, value))
        })
        .map_or_else(|| ID_FIELD.to_owned(), |key| (*key).to_owned())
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

fn form<'s>(shapes: &Shapes<'s>, route: &RestRoute, doc: &'s OpenApiDocument) -> Vec<ViewField> {
    let Some(value) = request_body(shapes.schemas, route, doc) else {
        return Vec::new();
    };
    let trail = [non_null(shapes.schemas, value)];
    let body = object(shapes.schemas, value);
    body.properties
        .iter()
        .filter(|(k, _)| *k != contract::plan::DRY_RUN_FIELD && !(route.item && *k == ID_FIELD))
        .map(|(k, v)| shapes.field(k, v, body.required.contains(k), &trail))
        .collect()
}

fn forms<'s>(
    shapes: &Shapes<'s>,
    routes: &[&RestRoute],
    doc: &'s OpenApiDocument,
) -> BTreeMap<ViewVerb, Vec<ViewField>> {
    routes
        .iter()
        .filter(|r| matches!(r.method, Method::Create | Method::Patch | Method::Upsert))
        .map(|r| (ViewVerb::of(r.method), form(shapes, r, doc)))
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

fn link_target_len(after_label: &str) -> usize {
    let mut depth = 0_usize;
    for (at, c) in after_label.char_indices() {
        match c {
            '(' => depth += 1,
            ')' => depth = depth.saturating_sub(1),
            _ => {}
        }
        if depth == 0 {
            return if at > 0 { at + 1 } else { 0 };
        }
    }
    0
}

fn plain_text(text: &str) -> String {
    let mut plain = String::with_capacity(text.len());
    let mut rest = text;
    while let Some((before, opened)) = rest.split_once('[') {
        plain.push_str(before);
        let link = opened.split_once(']').and_then(|(label, after)| {
            let target = link_target_len(after);
            let is_link =
                target > 0 || (label.len() > 1 && label.starts_with('`') && label.ends_with('`'));
            is_link.then(|| (label, after.get(target..).unwrap_or_default()))
        });
        if let Some((label, after)) = link {
            plain.push_str(label);
            rest = after;
        } else {
            plain.push('[');
            rest = opened;
        }
    }
    plain.push_str(rest);
    plain.replace('`', "").replace("Self::", "")
}

fn description(value: &JsonSchemaDoc) -> Option<String> {
    value
        .get("description")
        .and_then(JsonSchemaDoc::as_str)
        .map(plain_text)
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

fn applied_value<'s>(
    schemas: &'s ComponentSchemas,
    response: &'s JsonSchemaDoc,
) -> &'s JsonSchemaDoc {
    alternatives(response)
        .find_map(|variant| deref(schemas, variant).get("properties")?.get("value"))
        .unwrap_or(response)
}

fn every_field<'s>(
    schemas: &'s ComponentSchemas,
    value: &'s JsonSchemaDoc,
) -> Vec<(&'s str, &'s JsonSchemaDoc)> {
    let mut seen = BTreeSet::new();
    std::iter::once(value)
        .chain(alternatives(value))
        .flat_map(|shape| object(schemas, shape).properties)
        .filter(|(key, _)| seen.insert(*key))
        .collect()
}

fn result<'s>(shapes: &Shapes<'s>, route: &RestRoute, doc: &'s OpenApiDocument) -> Vec<ViewDetail> {
    let schemas = shapes.schemas;
    response_item(schemas, route, doc)
        .map(|response| non_null(schemas, applied_value(schemas, response)))
        .map(|value| shapes.items(value).unwrap_or(value))
        .map(|value| {
            every_field(schemas, value)
                .into_iter()
                .map(|(key, field)| shapes.detail(key, field, &[deref(schemas, value)]))
                .collect()
        })
        .unwrap_or_default()
}

fn actions<'s>(
    shapes: &Shapes<'s>,
    subs: &[&RestRoute],
    doc: &'s OpenApiDocument,
) -> Vec<ViewAction> {
    let mut actions: Vec<ViewAction> = subs
        .iter()
        .filter(|r| r.method == Method::Create)
        .map(|r| {
            let SubRoute {
                name,
                title,
                description,
            } = sub_route(r, request_body(shapes.schemas, r, doc));
            ViewAction {
                name,
                title,
                description,
                path: r.path.to_owned(),
                access: access(r),
                form: form(shapes, r, doc),
                result: result(shapes, r, doc),
                plannable: plannable(r, doc),
            }
        })
        .collect();
    actions.sort_by(|a, b| a.name.cmp(&b.name));
    actions
}

fn related<'s>(
    shapes: &Shapes<'s>,
    subs: &[&RestRoute],
    doc: &'s OpenApiDocument,
) -> Vec<ViewRelated> {
    let mut related: Vec<ViewRelated> = subs
        .iter()
        .filter(|r| matches!(r.method, Method::List | Method::Get))
        .map(|r| {
            let schemas = shapes.schemas;
            let response = response_item(schemas, r, doc);
            let SubRoute {
                name,
                title,
                description,
            } = sub_route(r, response);
            let many = r.method == Method::List;
            let (columns, sections) = match response {
                Some(value) if many => {
                    let item = object(schemas, value);
                    let primary = primary(schemas, &item);
                    let status = status(schemas, &item).map(|s| s.field);
                    (
                        columns(
                            shapes,
                            value,
                            &ColumnChoice {
                                primary: &primary,
                                status: status.as_deref(),
                                declared: None,
                                sort_keys: &sort_keys(schemas, r, doc),
                            },
                        ),
                        Vec::new(),
                    )
                }
                Some(value) => (Vec::new(), sections(shapes, value)),
                None => (Vec::new(), Vec::new()),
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

fn resource_view<'s>(
    shapes: &Shapes<'s>,
    resource: &str,
    routes: &[&RestRoute],
    subs: &[&RestRoute],
    doc: &'s OpenApiDocument,
) -> ResourceView {
    let schemas = shapes.schemas;
    let read = routes
        .iter()
        .find(|r| r.method == Method::Get)
        .or_else(|| routes.iter().find(|r| r.method == Method::List));
    let item_value = read
        .and_then(|r| response_item(schemas, r, doc))
        .unwrap_or(&JsonSchemaDoc::Null);
    let hints = overrides(item_value);
    let item = object(schemas, item_value);
    let last_segment = last_segment(resource);
    let label = hints
        .label
        .unwrap_or_else(|| title_case(&singular_of(last_segment)));
    let primary = hints.primary.unwrap_or_else(|| primary(schemas, &item));
    let status = hints
        .status
        .and_then(|field| status_at(schemas, &item, &field))
        .or_else(|| status(schemas, &item));
    let list = routes.iter().find(|r| r.method == Method::List);
    let singleton = list.is_none() && routes.iter().all(|r| !r.item);
    let sort_keys = list.map(|r| sort_keys(schemas, r, doc)).unwrap_or_default();
    ResourceView {
        version: VIEWS_SCHEMA_VERSION,
        key: hints.key,
        resource: resource.to_owned(),
        path: format!("{V1_PREFIX}{resource}"),
        plural: hints.plural.unwrap_or_else(|| {
            if singleton {
                label.clone()
            } else {
                plural_of(&label)
            }
        }),
        description: hints
            .description
            .as_deref()
            .map(plain_text)
            .or_else(|| description(item_value)),
        icon: Some(hints.icon.unwrap_or_else(|| last_segment.to_owned())),
        nav: hints.nav.unwrap_or(true),
        group: hints.group.unwrap_or(NavGroupKey::Operations),
        order: hints.order.unwrap_or(UNORDERED),
        singleton,
        columns: columns(
            shapes,
            item_value,
            &ColumnChoice {
                primary: &primary,
                status: status.as_ref().map(|s| s.field.as_str()),
                declared: hints.columns.as_deref(),
                sort_keys: &sort_keys,
            },
        ),
        sections: sections(shapes, item_value),
        primary,
        forms: forms(shapes, routes, doc),
        verbs: verbs(routes),
        actions: actions(shapes, subs, doc),
        related: related(shapes, subs, doc),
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
    let resources = routes
        .iter()
        .filter(|route| route.is_own())
        .map(|route| route.resource)
        .collect::<BTreeSet<_>>();
    let shapes = Shapes::new(&doc.components.schemas, resources);
    ViewsDocument::of(by_resource.into_iter().filter_map(|(resource, routes)| {
        let (own, subs): (Vec<&RestRoute>, Vec<&RestRoute>) =
            routes.into_iter().partition(|route| route.is_own());
        (!own.is_empty()).then(|| resource_view(&shapes, resource, &own, &subs, doc))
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
        assert_eq!(columns, ["name", "status", "updatedAt"]);
    }

    fn shapes(schemas: &ComponentSchemas) -> Shapes<'_> {
        Shapes::new(
            schemas,
            [
                "shares",
                "fleet.secret-holders",
                "systems",
                "a.nets",
                "b.nets",
            ],
        )
    }

    fn column_keys(item: &JsonSchemaDoc) -> Vec<String> {
        let schemas = ComponentSchemas::new();
        let object = object(&schemas, item);
        let status = status(&schemas, &object).map(|status| status.field);
        columns(
            &shapes(&schemas),
            item,
            &ColumnChoice {
                primary: &primary(&schemas, &object),
                status: status.as_deref(),
                declared: None,
                sort_keys: &[],
            },
        )
        .into_iter()
        .map(|column| column.key)
        .collect()
    }

    fn item_of(properties: &JsonSchemaDoc) -> JsonSchemaDoc {
        json!({"type": "object", "properties": properties})
    }

    #[test]
    fn columns_run_from_the_primary_to_the_timestamps() {
        let item = item_of(&json!({
            "createdAt": {"type": "string", "format": "date-time"},
            "host": {"type": "string"},
            "enabled": {"type": "boolean"},
            "shareId": {"type": "string"},
            "shareName": {"type": "string"},
            "kind": {"type": "string", "enum": ["a", "b"]},
            "state": {"type": "string", "enum": ["ok", "failed"]},
            "name": {"type": "string"},
            "id": {"type": "string"}
        }));
        assert_eq!(
            column_keys(&item),
            ["name", "state", "kind", "shareName", "enabled", "host"]
        );
    }

    #[test]
    fn columns_leave_out_secrets_free_text_and_row_revisions() {
        let item = item_of(&json!({
            "id": {"type": "string"},
            "token": {"type": "string", "x-orca-secret": true},
            "description": {"type": "string"},
            "version": {"type": "integer"},
            "ports": {"type": "array"},
            "ttl": {"type": ["integer", "null"]},
            "via": {"type": "boolean"}
        }));
        assert_eq!(column_keys(&item), ["id", "via", "ttl"]);
    }

    #[test]
    fn declared_columns_replace_the_ranking_and_know_what_sorts() {
        let schemas = ComponentSchemas::new();
        let item = item_of(&json!({
            "name": {"type": "string"},
            "usedBytes": {"type": ["integer", "null"]},
            "run": {"type": "object", "properties": {"version": {"type": "string"}}}
        }));
        let columns = columns(
            &shapes(&schemas),
            &item,
            &ColumnChoice {
                primary: "name",
                status: None,
                declared: Some(&["run.version".to_owned(), "usedBytes".to_owned()]),
                sort_keys: &["usedBytes".to_owned()],
            },
        );
        let shown: Vec<(&str, FieldWidget, bool)> = columns
            .iter()
            .map(|c| (c.key.as_str(), c.widget, c.sortable))
            .collect();
        assert_eq!(
            shown,
            [
                ("run.version", FieldWidget::Text, false),
                ("usedBytes", FieldWidget::Bytes, true)
            ]
        );
    }

    #[test]
    fn an_object_section_lists_its_fields_without_repeating_its_title() {
        let schemas = ComponentSchemas::new();
        let item = item_of(&json!({
            "health": {"type": "object", "properties": {
                "state": {"type": "string"},
                "sizeBytes": {"type": "integer"}
            }},
            "tags": {"type": "array", "items": {"type": "string"}}
        }));
        let sections = sections(&shapes(&schemas), &item);
        let shown: Vec<(&str, Vec<&str>)> = sections
            .iter()
            .map(|s| {
                (
                    s.title.as_str(),
                    s.fields.iter().map(|f| f.key.as_str()).collect(),
                )
            })
            .collect();
        assert_eq!(
            shown,
            [
                ("Health", vec!["health.state", "health.sizeBytes"]),
                ("Tags", vec!["tags"])
            ]
        );
        assert_eq!(sections[0].fields[1].widget, FieldWidget::Bytes);
    }

    #[test]
    fn a_short_item_borrows_enums_then_scalars_from_its_objects() {
        let item = item_of(&json!({
            "name": {"type": "string"},
            "wifi": {"type": "object", "properties": {
                "id": {"type": "string"},
                "ssid": {"type": "string"},
                "band": {"type": "string", "enum": ["2g", "5g"]}
            }},
            "updatedAt": {"type": "string", "format": "date-time"}
        }));
        assert_eq!(column_keys(&item), ["name", "wifi.band", "updatedAt"]);
    }

    #[test]
    fn a_union_lists_the_fields_its_variants_share_or_its_first_variants() {
        let variant = |fields: &[&str]| {
            let properties: serde_json::Map<String, JsonSchemaDoc> = fields
                .iter()
                .map(|field| ((*field).to_owned(), json!({"type": "string"})))
                .collect();
            item_of(&properties.into())
        };
        let sharing = json!({"anyOf": [variant(&["zone", "mode"]), variant(&["mode", "size"])]});
        assert_eq!(column_keys(&sharing), ["mode"]);
        let apart = json!({"anyOf": [variant(&["zone", "mode"]), variant(&["size"])]});
        assert_eq!(column_keys(&apart), ["zone", "mode"]);
    }

    #[test]
    fn a_primary_is_the_most_name_like_field() {
        let of = |keys: &[&str]| {
            let properties: serde_json::Map<String, JsonSchemaDoc> = keys
                .iter()
                .map(|key| ((*key).to_owned(), json!({"type": "string"})))
                .collect();
            let schemas = ComponentSchemas::new();
            primary(&schemas, &object(&schemas, &item_of(&properties.into())))
        };
        assert_eq!(of(&["id", "label", "name"]), "name");
        assert_eq!(of(&["title", "label"]), "label");
        assert_eq!(of(&["target", "host", "username"]), "username");
        assert_eq!(of(&["id", "repository"]), "repository");
        assert_eq!(of(&["id", "tool"]), "id");
    }

    #[test]
    fn a_declared_status_wins_and_leaves_the_default_as_a_column() {
        let item = widget_item(&json!({
            VIEW_EXTENSION: {"status": "level"},
            "properties": {
                "name": {"type": "string"},
                "status": {"type": "string", "enum": ["running"]},
                "level": {"type": "string", "enum": ["critical", "info"]}
            }
        }));
        let view = view_of(item);
        assert_eq!(
            view.status.map(|status| status.field).as_deref(),
            Some("level")
        );
        let columns: Vec<&str> = view.columns.iter().map(|c| c.key.as_str()).collect();
        assert_eq!(columns, ["name", "level", "status"]);
    }

    #[test]
    fn descriptions_lose_link_syntax_and_backticks() {
        assert_eq!(plain_text("(see [`Auto`]) ([a])"), "(see Auto) ([a])");
        assert_eq!(
            plain_text(
                "The default is [`Safe`](Self::Safe), see [`run`](Self::run()) or [`Force`]."
            ),
            "The default is Safe, see run or Force."
        );
        assert_eq!(
            plain_text("Read [the guide](https://x.y)."),
            "Read the guide."
        );
        assert_eq!(
            plain_text("`host_actions: [os_packages]` or [a] (b) [open"),
            "host_actions: [os_packages] or [a] (b) [open"
        );
    }

    #[test]
    fn a_status_may_sit_one_level_inside_a_health_object() {
        let schemas = ComponentSchemas::new();
        let item = item_of(&json!({
            "kind": {"type": "string", "enum": ["a"]},
            "health": {"type": "object", "properties": {
                "state": {"type": "string", "enum": ["ok", "failed"]}
            }}
        }));
        let status = status(&schemas, &object(&schemas, &item)).expect("status");
        assert_eq!(status.field, "health.state");
        assert_eq!(status.severities["failed"], Severity::Critical);
        assert_eq!(column_keys(&item)[0], "health.state");
    }

    #[test]
    fn a_described_enum_keeps_every_option() {
        let described = json!({"description": "How to detach.", "oneOf": [
            {"type": "string", "enum": ["lazy"]},
            {"type": "string", "const": "force", "description": "Detach now."}
        ]});
        let nullable = json!({"anyOf": [described, {"type": "null"}]});
        let schemas = ComponentSchemas::new();
        assert_eq!(options(&schemas, &nullable), ["lazy", "force"]);
        let field = shapes(&schemas).field("mode", &nullable, false, &[]);
        assert_eq!(field.widget, FieldWidget::Select);
        assert_eq!(field.description.as_deref(), Some("How to detach."));
    }

    #[test]
    fn a_reference_names_the_one_resource_its_id_belongs_to() {
        let schemas = ComponentSchemas::new();
        let shapes = shapes(&schemas);
        let text = json!({"type": "string"});
        let reference = |key: &str| shapes.reference(key, &text);
        assert_eq!(reference("shareId").as_deref(), Some("shares"));
        assert_eq!(
            reference("secret_holder_id").as_deref(),
            Some("fleet.secret-holders")
        );
        assert_eq!(reference("ownerShareId"), None);
        assert_eq!(reference("netId"), None);
        assert_eq!(reference("share"), None);
        let declared = json!({"type": "string", "x-orca-ref": "system"});
        assert_eq!(
            shapes.reference("target", &declared).as_deref(),
            Some("systems")
        );
        let opted_out = json!({"type": "string", "x-orca-ref": ""});
        assert_eq!(shapes.reference("shareId", &opted_out), None);
    }

    #[test]
    fn fields_nest_to_the_depth_limit_and_stop_when_a_type_repeats() {
        let nested = |inner: &JsonSchemaDoc| item_of(&json!({"inner": inner}));
        let deep = nested(&nested(&nested(&nested(&json!({"type": "string"})))));
        let schemas = ComponentSchemas::from([(
            "Tree".to_owned(),
            schema(item_of(&json!({
                "label": {"type": "string"},
                "children": {"type": "array", "items": {"$ref": "#/components/schemas/Tree"}}
            }))),
        )]);
        let shapes = shapes(&schemas);
        let first = shapes.field("inner", &deep, true, &[&JsonSchemaDoc::Null]);
        let third = &first.fields[0].fields[0];
        assert_eq!(third.widget, FieldWidget::Object);
        assert!(third.fields.is_empty());

        let holder = item_of(&json!({"tree": {"$ref": "#/components/schemas/Tree"}}));
        let sections = sections(&shapes, &holder);
        let children = &sections[0].fields[1];
        assert_eq!(children.key, "tree.children");
        assert_eq!(children.widget, FieldWidget::List);
        assert!(children.fields.is_empty());
    }

    #[test]
    fn a_list_field_describes_its_items() {
        let schemas = ComponentSchemas::new();
        let shapes = shapes(&schemas);
        let modes = json!({"type": "array", "items": {"type": "string", "enum": ["fast", "safe"]}});
        let modes = shapes.field("modes", &modes, false, &[]);
        assert_eq!(modes.item, Some(FieldWidget::Select));
        assert_eq!(modes.constraints.options, ["fast", "safe"]);
        let rows =
            json!({"type": "array", "items": item_of(&json!({"port": {"type": "integer"}}))});
        let rows = shapes.field("rows", &rows, false, &[]);
        assert_eq!(rows.item, None);
        assert_eq!(keys(&rows.fields), ["port"]);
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
        assert_eq!(columns, ["name", "status", "updatedAt"]);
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
