pub mod cli;
pub mod cutover;
pub mod mcp;
mod render;
mod schema;
pub mod seams;
pub mod spec;

use std::collections::BTreeMap;
use std::path::Path;

use anyhow::Context;

use crate::schema::Schemas;
use crate::spec::SpecDocument;

pub const INDEX_FILE: &str = "index.md";
const MARKDOWN_EXTENSION: &str = "md";

pub type RenderedDocs = BTreeMap<String, String>;

pub type DocTree = BTreeMap<&'static str, RenderedDocs>;

pub const API_DIR: &str = "api";
pub const MCP_DIR: &str = "mcp";
pub const CLI_DIR: &str = "cli";
pub const SEAMS_DIR: &str = "seams";
pub const CUTOVER_DIR: &str = "dev/api-cutover-gaps";
pub const DOC_DIRS: [&str; 5] = [API_DIR, MCP_DIR, CLI_DIR, SEAMS_DIR, CUTOVER_DIR];

#[must_use]
pub fn page_name(name: &str) -> String {
    format!("{name}.{MARKDOWN_EXTENSION}")
}

pub fn parse_spec(spec_json: &str) -> anyhow::Result<SpecDocument> {
    serde_json::from_str(spec_json).context("parse the OpenAPI document")
}

#[derive(Debug)]
pub struct Sources<'a> {
    pub api_spec: &'a str,
    pub legacy_spec: &'a str,
    pub live_spec: &'a SpecDocument,
    pub mcp_tools: &'a [mcp::DocTool],
    pub cli: &'a orca::clap::Command,
    pub seams: &'a [seams::Seam],
}

pub fn render_tree(sources: &Sources<'_>) -> anyhow::Result<DocTree> {
    Ok(DocTree::from([
        (API_DIR, render(sources.api_spec)?),
        (MCP_DIR, mcp::render(sources.live_spec, sources.mcp_tools)),
        (CLI_DIR, cli::render(sources.cli)),
        (SEAMS_DIR, seams::render(sources.seams)),
        (
            CUTOVER_DIR,
            cutover::render(
                &parse_spec(sources.api_spec)?,
                &parse_spec(sources.legacy_spec)?,
            )?,
        ),
    ]))
}

pub fn write_tree(root: &Path, tree: &DocTree) -> anyhow::Result<()> {
    for (dir, files) in tree {
        write_files(&root.join(dir), files)?;
    }
    Ok(())
}

pub fn render(spec_json: &str) -> anyhow::Result<RenderedDocs> {
    let document = parse_spec(spec_json)?;
    let schemas = Schemas::new(&document.components.schemas);
    let resources = render::resources(&document);
    let mut files = RenderedDocs::new();
    files.insert(
        INDEX_FILE.to_owned(),
        render::index_page(&schemas, &resources),
    );
    for resource in &resources {
        files.insert(
            page_name(&resource.name),
            render::resource_page(&schemas, resource),
        );
    }
    Ok(files)
}

pub fn read(dir: &Path) -> anyhow::Result<RenderedDocs> {
    let mut files = RenderedDocs::new();
    if !dir.exists() {
        return Ok(files);
    }
    for entry in std::fs::read_dir(dir).with_context(|| format!("read {}", dir.display()))? {
        let path = entry?.path();
        if path
            .extension()
            .is_some_and(|ext| ext == MARKDOWN_EXTENSION)
            && let Some(name) = path.file_name().and_then(|name| name.to_str())
        {
            files.insert(name.to_owned(), std::fs::read_to_string(&path)?);
        }
    }
    Ok(files)
}

fn write_files(dir: &Path, files: &RenderedDocs) -> anyhow::Result<()> {
    std::fs::create_dir_all(dir).with_context(|| format!("create {}", dir.display()))?;
    for stale in read(dir)?.keys().filter(|name| !files.contains_key(*name)) {
        std::fs::remove_file(dir.join(stale))?;
    }
    for (name, content) in files {
        std::fs::write(dir.join(name), content)?;
    }
    Ok(())
}
