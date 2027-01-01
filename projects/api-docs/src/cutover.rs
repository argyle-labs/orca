use std::collections::{BTreeMap, BTreeSet};

use anyhow::Context;

use crate::RenderedDocs;
use crate::spec::SpecDocument;

pub const README_FILE: &str = "README.md";
pub const REMOVED_FILE: &str = "removed.md";
pub const LEGACY_SPEC_FILE: &str = "legacy-openapi.json";

const TARGETS: &str = include_str!("cutover.toml");
const README_HEAD: &str = include_str!("cutover_index.md");
const RESOURCE_PREFIX: &str = "/v1/";
const LEGACY_TOOL_PREFIX: &str = "/api/v1/";

#[orca::object(deserialize_only, no_schema, default, no_clone)]
#[orca(default)]
struct Cutover {
    target: Vec<CutoverTarget>,
    blocker: Vec<CutoverBlocker>,
}

#[orca::object(deserialize_only, no_schema, default, no_clone)]
#[orca(default)]
struct CutoverTarget {
    endpoint: String,
    section: Option<String>,
    absorbs: Vec<String>,
}

#[orca::object(deserialize_only, no_schema, default, no_clone)]
#[orca(default)]
struct CutoverBlocker {
    tool: String,
    breaks: String,
    replacement: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CutoverStatus {
    Built,
    Planned,
}

impl CutoverStatus {
    const fn label(self) -> &'static str {
        match self {
            Self::Built => "built",
            Self::Planned => "planned",
        }
    }
}

struct CutoverRow<'a> {
    endpoint: String,
    status: CutoverStatus,
    absorbs: &'a [String],
}

fn section_of(path: &str) -> &str {
    path.trim_start_matches(RESOURCE_PREFIX)
        .split(['/', '.', '?'])
        .next()
        .unwrap_or_default()
}

fn status(spec: &SpecDocument, endpoint: &str) -> anyhow::Result<CutoverStatus> {
    let (method, target) = endpoint
        .split_once(' ')
        .with_context(|| format!("cutover endpoint `{endpoint}` is not `METHOD /v1/path`"))?;
    let (path, query) = target
        .split_once('?')
        .map_or((target, None), |(path, query)| {
            (path, query.split('=').next())
        });
    let served = spec
        .paths
        .get(path)
        .and_then(|item| item.operations().find(|(verb, _)| *verb == method))
        .is_some_and(|(_, op)| {
            query.is_none_or(|name| {
                op.parameters
                    .iter()
                    .any(|param| param.name == name && param.location == "query")
            })
        });
    Ok(if served {
        CutoverStatus::Built
    } else {
        CutoverStatus::Planned
    })
}

fn absorb_key(absorb: &str) -> &str {
    absorb.split_whitespace().next().unwrap_or_default()
}

fn sections<'a>(
    spec: &SpecDocument,
    targets: &'a Cutover,
) -> anyhow::Result<BTreeMap<String, Vec<CutoverRow<'a>>>> {
    let by_endpoint: BTreeMap<&str, &CutoverTarget> = targets
        .target
        .iter()
        .map(|target| (target.endpoint.as_str(), target))
        .collect();
    let mut sections: BTreeMap<String, Vec<CutoverRow<'a>>> = BTreeMap::new();
    let mut served = BTreeSet::new();
    for (path, item) in spec
        .paths
        .iter()
        .filter(|(path, _)| path.starts_with(RESOURCE_PREFIX))
    {
        for (method, _) in item.operations() {
            let endpoint = format!("{method} {path}");
            let target = by_endpoint.get(endpoint.as_str());
            let section = target
                .and_then(|target| target.section.clone())
                .unwrap_or_else(|| section_of(path).to_owned());
            sections.entry(section).or_default().push(CutoverRow {
                absorbs: target.map_or(&[], |target| target.absorbs.as_slice()),
                endpoint: endpoint.clone(),
                status: CutoverStatus::Built,
            });
            served.insert(endpoint);
        }
    }
    for target in targets
        .target
        .iter()
        .filter(|t| !served.contains(&t.endpoint))
    {
        let path = target.endpoint.split_once(' ').map_or("", |(_, path)| path);
        let section = target
            .section
            .clone()
            .unwrap_or_else(|| section_of(path).to_owned());
        sections.entry(section).or_default().push(CutoverRow {
            status: status(spec, &target.endpoint)?,
            endpoint: target.endpoint.clone(),
            absorbs: &target.absorbs,
        });
    }
    Ok(sections)
}

fn readme(sections: &BTreeMap<String, Vec<CutoverRow<'_>>>, blockers: &[CutoverBlocker]) -> String {
    let mut lines = vec![README_HEAD.trim_end().to_owned(), String::new()];
    lines.push("## Endpoints".to_owned());
    lines.push(String::new());
    for (section, rows) in sections {
        lines.push(format!("### {section}"));
        lines.push(String::new());
        lines.push("| Endpoint | CutoverStatus | Absorbs |".to_owned());
        lines.push("|---|---|---|".to_owned());
        for row in rows {
            lines.push(format!(
                "| `{}` | {} | {} |",
                row.endpoint,
                row.status.label(),
                row.absorbs.join(", ")
            ));
        }
        lines.push(String::new());
    }
    lines.push("## Blockers".to_owned());
    lines.push(String::new());
    lines.push("Kept because deleting them breaks startup, mesh join or self-update.".to_owned());
    lines.push(String::new());
    lines.push("| Tool | Breaks | Replaced by |".to_owned());
    lines.push("|---|---|---|".to_owned());
    for blocker in blockers {
        lines.push(format!(
            "| `{}` | {} | {} |",
            blocker.tool, blocker.breaks, blocker.replacement
        ));
    }
    lines.push(String::new());
    lines.join("\n")
}

fn removed(
    legacy: &SpecDocument,
    sections: &BTreeMap<String, Vec<CutoverRow<'_>>>,
    blockers: &[CutoverBlocker],
) -> String {
    let mut absorbed_by: BTreeMap<&str, Vec<String>> = BTreeMap::new();
    for row in sections.values().flatten() {
        for absorb in row.absorbs {
            absorbed_by
                .entry(absorb_key(absorb))
                .or_default()
                .push(format!("`{}` ({})", row.endpoint, row.status.label()));
        }
    }
    let mut lines = vec![
        "# Removed legacy routes".to_owned(),
        String::new(),
        format!(
            "Generated from [{LEGACY_SPEC_FILE}]({LEGACY_SPEC_FILE}) and [{README_FILE}]({README_FILE}) by `orca docs generate`. Do not edit by hand."
        ),
        String::new(),
        "| Tool | Legacy route | Now |".to_owned(),
        "|---|---|---|".to_owned(),
    ];
    for (path, item) in &legacy.paths {
        let tool = path.strip_prefix(LEGACY_TOOL_PREFIX).unwrap_or(path);
        let now = absorbed_by.get(tool).map_or_else(
            || {
                blockers
                    .iter()
                    .find(|blocker| blocker.tool == tool || blocker.tool == *path)
                    .map_or_else(
                        || "—".to_owned(),
                        |blocker| format!("blocker: {}", blocker.replacement),
                    )
            },
            |endpoints| endpoints.join(", "),
        );
        for (method, _) in item.operations() {
            lines.push(format!("| `{tool}` | `{method} {path}` | {now} |"));
        }
    }
    lines.push(String::new());
    lines.join("\n")
}

pub fn render(spec: &SpecDocument, legacy: &SpecDocument) -> anyhow::Result<RenderedDocs> {
    let targets: Cutover = toml::from_str(TARGETS).context("parse cutover.toml")?;
    let sections = sections(spec, &targets)?;
    Ok(RenderedDocs::from([
        (README_FILE.to_owned(), readme(&sections, &targets.blocker)),
        (
            REMOVED_FILE.to_owned(),
            removed(legacy, &sections, &targets.blocker),
        ),
    ]))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec() -> SpecDocument {
        crate::parse_spec(
            r#"{"paths":{"/v1/routes":{"get":{"parameters":[{"name":"watch","in":"query"}]}},"/v1/alerts":{"get":{}}}}"#,
        )
        .unwrap()
    }

    #[test]
    fn a_row_is_built_only_when_the_spec_serves_it() {
        let spec = spec();
        assert_eq!(
            status(&spec, "GET /v1/routes").unwrap(),
            CutoverStatus::Built
        );
        assert_eq!(
            status(&spec, "GET /v1/routes?watch=true").unwrap(),
            CutoverStatus::Built
        );
        assert_eq!(
            status(&spec, "GET /v1/alerts?watch=true").unwrap(),
            CutoverStatus::Planned
        );
        assert_eq!(
            status(&spec, "POST /v1/alerts").unwrap(),
            CutoverStatus::Planned
        );
    }

    #[test]
    fn every_target_parses_as_an_endpoint() {
        let targets: Cutover = toml::from_str(TARGETS).unwrap();
        let spec = spec();
        for target in &targets.target {
            status(&spec, &target.endpoint).unwrap();
        }
    }
}
