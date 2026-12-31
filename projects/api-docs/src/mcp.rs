use std::collections::BTreeMap;

use crate::render::{field_table, first_paragraph, operation_ref, schema_section};
use crate::schema::{Schemas, cell};
use crate::spec::{SpecDocument, SpecNode, SpecOperation};
use crate::{INDEX_FILE, RenderedDocs, page_name};

#[orca::object(deserialize_only, no_schema, no_clone)]
pub struct McpDefinition {
    pub name: String,
    #[orca(default)]
    pub description: Option<String>,
    #[orca(rename = "inputSchema", default)]
    pub input_schema: SpecNode,
}

#[derive(Debug)]
pub struct McpTool {
    pub name: String,
    pub source: String,
    pub operation_id: String,
    pub description: String,
    pub input: SpecNode,
}

impl McpTool {
    #[must_use]
    pub fn new(definition: McpDefinition, source: String, operation_id: String) -> Self {
        Self {
            name: definition.name,
            source,
            operation_id,
            description: definition.description.unwrap_or_default(),
            input: definition.input_schema,
        }
    }
}

struct Mapped<'d> {
    tool: &'d McpTool,
    rest: Option<(&'d str, &'static str, &'d SpecOperation)>,
}

impl Mapped<'_> {
    fn group(&self) -> String {
        self.rest
            .and_then(|(_, _, operation)| operation.tags.first().cloned())
            .unwrap_or_else(|| {
                self.tool
                    .source
                    .split(['.', '_'])
                    .next()
                    .unwrap_or_default()
                    .to_owned()
            })
    }

    fn rest_cell(&self) -> String {
        self.rest.map_or_else(
            || "—".to_owned(),
            |(path, method, _)| format!("`{method} {path}`"),
        )
    }
}

fn find_operation<'d>(
    spec: &'d SpecDocument,
    tool: &McpTool,
) -> Option<(&'d str, &'static str, &'d SpecOperation)> {
    spec.paths.iter().find_map(|(path, item)| {
        item.operations()
            .find(|(_, operation)| {
                [tool.source.as_str(), tool.operation_id.as_str()]
                    .contains(&operation.operation_id.as_str())
            })
            .map(|(method, operation)| (path.as_str(), method, operation))
    })
}

const INDEX_HEAD: &str = include_str!("mcp_index.md");

fn tool_section(spec: &Schemas<'_>, mapped: &Mapped<'_>, lines: &mut Vec<String>) {
    let tool = mapped.tool;
    lines.push(format!("## `{}`", tool.name));
    lines.push(String::new());
    let description = first_paragraph(&tool.description);
    if !description.is_empty() {
        lines.push(description);
        lines.push(String::new());
    }
    if let Some(rest) = mapped.rest {
        lines.push(format!("REST: {}", operation_ref(rest)));
        lines.push(String::new());
    }
    let no_defs = BTreeMap::new();
    let defs = match &tool.input {
        SpecNode::Schema(schema) => schema.defs.as_ref().unwrap_or(&no_defs),
        SpecNode::Bool(_) => &no_defs,
    };
    let input = Schemas::new(defs);
    let fields = input.fields(&tool.input);
    lines.push("### Input".to_owned());
    lines.push(String::new());
    if fields.is_empty() {
        lines.push("None.".to_owned());
    } else {
        field_table(&fields, lines);
    }
    lines.push(String::new());
    let output = mapped.rest.and_then(|(_, _, operation)| {
        operation
            .responses
            .iter()
            .find(|(status, _)| status.starts_with('2'))
            .and_then(|(_, response)| response.json())
    });
    if let Some(output) = output {
        schema_section(spec, "### Output", output, lines);
    }
}

#[must_use]
pub fn render(spec: &SpecDocument, tools: &[McpTool]) -> RenderedDocs {
    let schemas = Schemas::new(&spec.components.schemas);
    let mut sorted: Vec<&McpTool> = tools.iter().collect();
    sorted.sort_by(|a, b| a.name.cmp(&b.name));
    let mapped: Vec<Mapped<'_>> = sorted
        .into_iter()
        .map(|tool| Mapped {
            tool,
            rest: find_operation(spec, tool),
        })
        .collect();
    let mut groups: BTreeMap<String, Vec<&Mapped<'_>>> = BTreeMap::new();
    for entry in &mapped {
        groups.entry(entry.group()).or_default().push(entry);
    }
    let mut index = vec![INDEX_HEAD.trim_end().to_owned(), String::new()];
    index.push("## Tools".to_owned());
    index.push(String::new());
    index.push("| Tool | Description | REST |".to_owned());
    index.push("|---|---|---|".to_owned());
    let mut files = RenderedDocs::new();
    for (group, entries) in &groups {
        let mut lines = vec![format!("# {group}"), String::new()];
        for entry in entries {
            index.push(format!(
                "| [`{}`]({}) | {} | {} |",
                entry.tool.name,
                page_name(group),
                cell(&first_paragraph(&entry.tool.description)),
                entry.rest_cell()
            ));
            tool_section(&schemas, entry, &mut lines);
        }
        files.insert(page_name(group), lines.join("\n"));
    }
    index.push(String::new());
    files.insert(INDEX_FILE.to_owned(), index.join("\n"));
    files
}
