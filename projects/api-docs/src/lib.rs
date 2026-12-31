mod render;
mod schema;
pub mod spec;

use std::collections::BTreeMap;
use std::path::Path;

use anyhow::Context;

use crate::schema::Schemas;
use crate::spec::SpecDocument;

pub const INDEX_FILE: &str = "index.md";
const MARKDOWN_EXTENSION: &str = "md";

pub type RenderedDocs = BTreeMap<String, String>;

pub fn render(spec_json: &str) -> anyhow::Result<RenderedDocs> {
    let document: SpecDocument =
        serde_json::from_str(spec_json).context("parse the OpenAPI document")?;
    let schemas = Schemas::new(&document.components.schemas);
    let resources = render::resources(&document);
    let mut files = RenderedDocs::new();
    files.insert(
        INDEX_FILE.to_owned(),
        render::index_page(&schemas, &resources),
    );
    for resource in &resources {
        files.insert(
            format!("{}.{MARKDOWN_EXTENSION}", resource.name),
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

pub fn write(spec: &Path, dir: &Path) -> anyhow::Result<()> {
    let text = std::fs::read_to_string(spec).with_context(|| format!("read {}", spec.display()))?;
    let files = render(&text)?;
    std::fs::create_dir_all(dir).with_context(|| format!("create {}", dir.display()))?;
    for stale in read(dir)?.keys().filter(|name| !files.contains_key(*name)) {
        std::fs::remove_file(dir.join(stale))?;
    }
    for (name, content) in &files {
        std::fs::write(dir.join(name), content)?;
    }
    Ok(())
}
