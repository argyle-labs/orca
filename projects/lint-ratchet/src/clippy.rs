use std::collections::{BTreeMap, BTreeSet};
use std::io::{BufRead, BufReader};
use std::path::Path;
use std::process::Stdio;

use serde::Deserialize;

use crate::error::RatchetError;
use crate::scope::{self, Selection, Workspace};

#[derive(Debug, Deserialize)]
struct CargoMessage {
    reason: String,
    package_id: Option<String>,
    message: Option<Diagnostic>,
}

#[derive(Debug, Deserialize)]
struct Diagnostic {
    level: String,
    message: String,
    code: Option<Code>,
    spans: Vec<Span>,
    rendered: Option<String>,
}

#[derive(Debug, Deserialize)]
struct Code {
    code: String,
}

#[derive(Debug, Deserialize)]
struct Span {
    file_name: String,
    line_start: u64,
    column_start: u64,
    is_primary: bool,
}

#[derive(Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Site {
    krate: String,
    lint: String,
    file: String,
    line: u64,
    column: u64,
    text: String,
}

#[derive(Debug, Default)]
pub(crate) struct Counts(pub BTreeMap<String, BTreeMap<String, u64>>);

impl Counts {
    pub(crate) fn total(&self) -> u64 {
        self.0.values().flat_map(BTreeMap::values).sum()
    }
}

pub(crate) fn count(
    root: &Path,
    workspace: &Workspace,
    selection: &Selection,
) -> Result<Counts, RatchetError> {
    let packages = match selection {
        Selection::Crates(crates) if crates.is_empty() => return Ok(Counts::default()),
        Selection::Crates(crates) => crates.iter().flat_map(|c| ["-p", c.as_str()]).collect(),
        Selection::Workspace(_) => vec!["--workspace"],
    };
    let mut child = scope::command("cargo")
        .args([
            "clippy",
            "--locked",
            "--all-targets",
            "--message-format=json",
        ])
        .args(packages)
        .current_dir(root)
        .stdout(Stdio::piped())
        .spawn()
        .map_err(|source| RatchetError::Spawn {
            command: "cargo clippy".to_owned(),
            source,
        })?;
    let mut sites = BTreeSet::new();
    let mut errors = Vec::new();
    if let Some(stdout) = child.stdout.take() {
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            collect(&line, workspace, selection, &mut sites, &mut errors);
        }
    }
    child.wait().map_err(|source| RatchetError::Spawn {
        command: "cargo clippy".to_owned(),
        source,
    })?;
    if !errors.is_empty() {
        return Err(RatchetError::Compile(errors.join("\n")));
    }
    let mut counts = Counts::default();
    for site in sites {
        *counts
            .0
            .entry(site.krate)
            .or_default()
            .entry(site.lint)
            .or_default() += 1;
    }
    Ok(counts)
}

fn collect(
    line: &str,
    workspace: &Workspace,
    selection: &Selection,
    sites: &mut BTreeSet<Site>,
    errors: &mut Vec<String>,
) {
    let Ok(message) = serde_json::from_str::<CargoMessage>(line) else {
        return;
    };
    let (Some(diagnostic), Some(package_id)) = (message.message, message.package_id) else {
        return;
    };
    if message.reason != "compiler-message" {
        return;
    }
    let Some(krate) = workspace.crate_name(&package_id) else {
        return;
    };
    if !selection.includes(krate) {
        return;
    }
    match (diagnostic.level.as_str(), diagnostic.code) {
        ("error", _) => errors.push(diagnostic.rendered.unwrap_or_default()),
        ("warning", Some(code)) => {
            let primary = diagnostic.spans.into_iter().find(|s| s.is_primary);
            sites.insert(Site {
                krate: krate.to_owned(),
                lint: code.code,
                file: primary
                    .as_ref()
                    .map(|s| s.file_name.clone())
                    .unwrap_or_default(),
                line: primary.as_ref().map_or(0, |s| s.line_start),
                column: primary.as_ref().map_or(0, |s| s.column_start),
                text: diagnostic.message,
            });
        }
        _ => {}
    }
}
