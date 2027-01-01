use std::collections::BTreeMap;

use contract::seam::{SeamDoc, SeamOpDoc};
use orca::schemars::{Schema, SchemaGenerator};

use crate::render::{field_table, schema_section};
use crate::schema::{Schemas, cell};
use crate::spec::SpecNode;
use crate::{INDEX_FILE, RenderedDocs, page_name};

#[derive(Debug)]
pub struct SeamOp {
    pub name: String,
    pub description: String,
    pub args: SpecNode,
    pub output: Option<SpecNode>,
    pub error: String,
}

#[derive(Debug)]
pub struct Seam {
    pub key: String,
    pub name: String,
    pub domain: String,
    pub description: String,
    pub version: u32,
    pub feeds: String,
    pub ops: Vec<SeamOp>,
    pub defs: BTreeMap<String, SpecNode>,
}

fn node(schema: &Schema) -> anyhow::Result<SpecNode> {
    Ok(serde_json::from_value(serde_json::to_value(schema)?)?)
}

fn op(doc: &SeamOpDoc) -> anyhow::Result<SeamOp> {
    Ok(SeamOp {
        name: doc.name.to_owned(),
        description: doc.description.to_owned(),
        args: node(&doc.args)?,
        output: doc.output.as_ref().map(node).transpose()?,
        error: doc.error.to_owned(),
    })
}

impl Seam {
    pub fn from_doc(doc: &SeamDoc) -> anyhow::Result<Self> {
        let mut generator = SchemaGenerator::default();
        let mut ops = (doc.ops)(&mut generator)
            .iter()
            .map(op)
            .collect::<anyhow::Result<Vec<_>>>()?;
        ops.sort_by(|a, b| a.name.cmp(&b.name));
        let defs = generator
            .take_definitions(true)
            .into_iter()
            .map(|(name, schema)| Ok((name, serde_json::from_value(schema)?)))
            .collect::<anyhow::Result<_>>()?;
        Ok(Self {
            key: doc.key(),
            name: doc.name.to_owned(),
            domain: doc.domain.to_owned(),
            description: doc.description.to_owned(),
            version: doc.version,
            feeds: doc.feeds.to_owned(),
            ops,
            defs,
        })
    }
}

const OBJECT_TYPE: &str = "object";

fn or_dash(text: &str) -> String {
    if text.is_empty() {
        "—".to_owned()
    } else {
        format!("`{text}`")
    }
}

fn op_section(schemas: &Schemas<'_>, op: &SeamOp, lines: &mut Vec<String>) {
    lines.push(format!("### `{}`", op.name));
    lines.push(String::new());
    let description = cell(&op.description);
    if !description.is_empty() {
        lines.push(description);
        lines.push(String::new());
    }
    lines.push("#### Args".to_owned());
    lines.push(String::new());
    let fields = schemas.fields(&op.args);
    let kind = Schemas::type_name(&op.args);
    if fields.is_empty() && kind == OBJECT_TYPE {
        lines.push("None.".to_owned());
    } else if fields.is_empty() {
        lines.push(format!("`{}`", cell(&kind)));
    } else {
        field_table(&fields, lines);
    }
    lines.push(String::new());
    if let Some(output) = &op.output {
        schema_section(schemas, "#### Output", output, lines);
    } else {
        lines.push("#### Output".to_owned());
        lines.push(String::new());
        lines.push("None.".to_owned());
        lines.push(String::new());
    }
    lines.push(format!("Errors: {}", or_dash(&op.error)));
    lines.push(String::new());
}

fn seam_page(seam: &Seam) -> String {
    let schemas = Schemas::new(&seam.defs);
    let mut lines = vec![format!("# {}", seam.key), String::new()];
    let description = cell(&seam.description);
    if !description.is_empty() {
        lines.push(description);
        lines.push(String::new());
    }
    lines.push("| Trait | Domain | Version | Feeds |".to_owned());
    lines.push("|---|---|---|---|".to_owned());
    lines.push(format!(
        "| `{}` | `{}` | {} | {} |",
        seam.name,
        seam.domain,
        seam.version,
        or_dash(&seam.feeds)
    ));
    lines.push(String::new());
    lines.push("## Ops".to_owned());
    lines.push(String::new());
    if seam.ops.is_empty() {
        lines.push("None.".to_owned());
        lines.push(String::new());
    }
    for op in &seam.ops {
        op_section(&schemas, op, &mut lines);
    }
    lines.join("\n")
}

const INDEX_HEAD: &str = include_str!("seams_index.md");

#[must_use]
pub fn render(seams: &[Seam]) -> RenderedDocs {
    let mut sorted: Vec<&Seam> = seams.iter().collect();
    sorted.sort_by(|a, b| a.key.cmp(&b.key));
    let mut index = vec![INDEX_HEAD.trim_end().to_owned(), String::new()];
    index.push("## Reference".to_owned());
    index.push(String::new());
    index.push("| Seam | Domain | Version | Feeds | Description |".to_owned());
    index.push("|---|---|---|---|---|".to_owned());
    let mut files = RenderedDocs::new();
    for seam in sorted {
        index.push(format!(
            "| [`{0}`]({1}) | `{2}` | {3} | {4} | {5} |",
            seam.key,
            page_name(&seam.key),
            seam.domain,
            seam.version,
            or_dash(&seam.feeds),
            cell(&seam.description)
        ));
        files.insert(page_name(&seam.key), seam_page(seam));
    }
    index.push(String::new());
    files.insert(INDEX_FILE.to_owned(), index.join("\n"));
    files
}
