use std::collections::{BTreeMap, BTreeSet};

use crate::spec::SpecNode;

use crate::schema::{SchemaField, Schemas, cell, ref_name};
use crate::spec::{SpecDocument, SpecOperation, SpecParameter};

const VERSION_PREFIX: &str = "/v1/";
const ERROR_COMPONENT: &str = "ApiError";
const FORM_STYLE: &str = "form";

pub(crate) struct DocResource<'d> {
    pub(crate) name: String,
    pub(crate) description: String,
    pub(crate) operations: Vec<(&'d str, &'static str, &'d SpecOperation)>,
}

fn resource_name(path: &str, operation: &SpecOperation) -> String {
    operation.tags.first().cloned().unwrap_or_else(|| {
        path.trim_start_matches(VERSION_PREFIX)
            .split('/')
            .next()
            .unwrap_or_default()
            .to_owned()
    })
}

#[must_use]
pub(crate) fn resources(document: &SpecDocument) -> Vec<DocResource<'_>> {
    let mut grouped: BTreeMap<String, DocResource<'_>> = BTreeMap::new();
    for (path, item) in document
        .paths
        .iter()
        .filter(|(path, _)| path.starts_with(VERSION_PREFIX))
    {
        for (method, operation) in item.operations() {
            let name = resource_name(path, operation);
            grouped
                .entry(name.clone())
                .or_insert_with(|| DocResource {
                    description: document
                        .tags
                        .iter()
                        .find(|tag| tag.name == name)
                        .map(|tag| cell(&tag.description))
                        .filter(|text| !text.is_empty())
                        .unwrap_or_else(|| cell(&operation.summary)),
                    name,
                    operations: Vec::new(),
                })
                .operations
                .push((path.as_str(), method, operation));
        }
    }
    grouped.into_values().collect()
}

pub(crate) fn field_table(fields: &[SchemaField], lines: &mut Vec<String>) {
    lines.push("| Field | Type | Required | Description |".to_owned());
    lines.push("|---|---|---|---|".to_owned());
    for field in fields {
        lines.push(format!(
            "| `{}` | `{}` | {} | {} |",
            field.name,
            cell(&field.kind),
            yes_no(field.required),
            field.description
        ));
    }
}

#[must_use]
pub(crate) fn operation_ref((path, method, operation): (&str, &str, &SpecOperation)) -> String {
    format!("`{method} {path}` (`{}`)", operation.operation_id)
}

#[must_use]
pub(crate) fn first_paragraph(text: &str) -> String {
    cell(text.split("\n\n").next().unwrap_or_default())
}

pub(crate) const fn yes_no(flag: bool) -> &'static str {
    if flag { "yes" } else { "no" }
}

pub(crate) fn schema_section(
    schemas: &Schemas<'_>,
    heading: &str,
    node: &SpecNode,
    lines: &mut Vec<String>,
) {
    lines.push(format!("{heading} (`{}`)", cell(&Schemas::type_name(node))));
    lines.push(String::new());
    let fields = schemas.fields(node);
    if !fields.is_empty() {
        field_table(&fields, lines);
        lines.push(String::new());
    }
}

fn parameter_rows(schemas: &Schemas<'_>, parameter: &SpecParameter) -> Vec<[String; 5]> {
    let expanded = parameter.style.as_deref() == Some(FORM_STYLE);
    let fields = if expanded {
        schemas.fields(&parameter.schema)
    } else {
        Vec::new()
    };
    if fields.is_empty() {
        let mut description = cell(&parameter.description);
        if description.is_empty() {
            description = schemas.description(&parameter.schema);
        }
        return vec![[
            parameter.name.clone(),
            parameter.location.clone(),
            cell(&Schemas::type_name(&parameter.schema)),
            yes_no(parameter.required).to_owned(),
            description,
        ]];
    }
    fields
        .into_iter()
        .map(|field| {
            [
                field.name,
                parameter.location.clone(),
                cell(&field.kind),
                yes_no(field.required).to_owned(),
                field.description,
            ]
        })
        .collect()
}

fn operation_section(
    schemas: &Schemas<'_>,
    (path, method, operation): (&str, &str, &SpecOperation),
    types: &mut BTreeSet<String>,
    lines: &mut Vec<String>,
) {
    lines.push(format!("### `{}`", operation.operation_id));
    lines.push(String::new());
    let summary = cell(&operation.summary);
    if !summary.is_empty() && summary != operation.operation_id {
        lines.push(summary);
        lines.push(String::new());
    }
    lines.push("| Method | Path | Operation | Needs |".to_owned());
    lines.push("|---|---|---|---|".to_owned());
    lines.push(format!(
        "| `{method}` | `{path}` | `{}` | {} |",
        operation.operation_id,
        operation.guard()
    ));
    lines.push(String::new());
    for parameter in &operation.parameters {
        types.extend(schemas.referenced(&parameter.schema));
    }
    let rows: Vec<[String; 5]> = operation
        .parameters
        .iter()
        .flat_map(|parameter| parameter_rows(schemas, parameter))
        .collect();
    if !rows.is_empty() {
        lines.push("#### Parameters".to_owned());
        lines.push(String::new());
        lines.push("| Name | In | Type | Required | Description |".to_owned());
        lines.push("|---|---|---|---|---|".to_owned());
        for [name, location, kind, required, description] in rows {
            lines.push(format!(
                "| `{name}` | {location} | `{kind}` | {required} | {description} |"
            ));
        }
        lines.push(String::new());
    }
    if let Some(body) = operation.request_body.as_ref().and_then(|body| body.json()) {
        types.extend(schemas.referenced(body));
        schema_section(schemas, "#### Request", body, lines);
    }
    let mut errors = Vec::new();
    for (status, response) in &operation.responses {
        let body = response.json();
        if !status.starts_with('2') {
            errors.push(format!(
                "| `{status}` | {} | `{}` |",
                cell(&response.description),
                body.map(|body| cell(&Schemas::type_name(body)))
                    .unwrap_or_default()
            ));
            continue;
        }
        if let Some(body) = body {
            types.extend(schemas.referenced(body));
            schema_section(schemas, &format!("#### Response {status}"), body, lines);
        }
    }
    if !errors.is_empty() {
        lines.push("#### Errors".to_owned());
        lines.push(String::new());
        lines.push("| Status | Description | Type |".to_owned());
        lines.push("|---|---|---|".to_owned());
        lines.extend(errors);
        lines.push(String::new());
    }
}

fn top_level_refs(operation: &SpecOperation) -> impl Iterator<Item = &str> {
    operation
        .request_body
        .iter()
        .filter_map(|body| body.json())
        .chain(operation.responses.values().filter_map(|r| r.json()))
        .chain(
            operation
                .parameters
                .iter()
                .map(|parameter| &parameter.schema),
        )
        .filter_map(ref_name)
}

#[must_use]
pub(crate) fn resource_page(schemas: &Schemas<'_>, resource: &DocResource<'_>) -> String {
    let mut lines = vec![format!("# {}", resource.name), String::new()];
    if !resource.description.is_empty() {
        lines.push(resource.description.clone());
        lines.push(String::new());
    }
    lines.push("## Operations".to_owned());
    lines.push(String::new());
    let mut types = BTreeSet::new();
    for &operation in &resource.operations {
        operation_section(schemas, operation, &mut types, &mut lines);
    }
    for (_, _, operation) in &resource.operations {
        for name in top_level_refs(operation) {
            types.remove(name);
        }
    }
    types.remove(ERROR_COMPONENT);
    let documented: Vec<(String, Vec<SchemaField>)> = types
        .into_iter()
        .filter_map(|name| {
            let fields = schemas.fields(schemas.component(&name)?);
            (!fields.is_empty()).then_some((name, fields))
        })
        .collect();
    if !documented.is_empty() {
        lines.push("## Types".to_owned());
        lines.push(String::new());
        for (name, fields) in documented {
            lines.push(format!("### `{name}`"));
            lines.push(String::new());
            if let Some(component) = schemas.component(&name) {
                let description = schemas.description(component);
                if !description.is_empty() {
                    lines.push(description);
                    lines.push(String::new());
                }
            }
            field_table(&fields, &mut lines);
            lines.push(String::new());
        }
    }
    if let Some((path, _, _)) = resource
        .operations
        .iter()
        .find(|(_, method, _)| *method == "GET")
    {
        lines.push("## Example".to_owned());
        lines.push(String::new());
        lines.push("```sh".to_owned());
        lines.push(format!(
            "curl -H \"Authorization: Bearer $ORCA_TOKEN\" \"$ORCA_URL{path}\""
        ));
        lines.push("```".to_owned());
        lines.push(String::new());
    }
    lines.join("\n")
}

const ERRORS_INTRO: &str = "A failed request returns a non-2xx status and an `ApiError` body.";
const INDEX_HEAD: &str = include_str!("index.md");

#[must_use]
pub(crate) fn index_page(schemas: &Schemas<'_>, resources: &[DocResource<'_>]) -> String {
    let mut lines = vec![INDEX_HEAD.trim_end().to_owned(), String::new()];
    if let Some(error) = schemas.component(ERROR_COMPONENT) {
        lines.push("## Errors".to_owned());
        lines.push(String::new());
        lines.push(ERRORS_INTRO.to_owned());
        lines.push(String::new());
        field_table(&schemas.fields(error), &mut lines);
        lines.push(String::new());
    }
    lines.push("## Resources".to_owned());
    lines.push(String::new());
    lines.push("| Resource | Description |".to_owned());
    lines.push("|---|---|".to_owned());
    for resource in resources {
        lines.push(format!(
            "| [`{0}`]({0}.md) | {1} |",
            resource.name, resource.description
        ));
    }
    lines.push(String::new());
    lines.join("\n")
}
