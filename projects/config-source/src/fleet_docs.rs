use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use rusqlite::Connection;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::authority::{self, RequiredAuthority};
use crate::git::Git;
use crate::store;

pub const FLEET_DIR: &str = "_fleet";

#[derive(Debug, Clone, Copy)]
pub struct FleetDocument {
    pub file: &'static str,
    pub validate: fn(&str) -> Vec<String>,
}

inventory::collect!(FleetDocument);

#[must_use]
pub fn fleet_document_path(repo_root: &Path, file: &str) -> PathBuf {
    repo_root.join("config").join(FLEET_DIR).join(file)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppliedDocument {
    pub text: String,
    pub path: PathBuf,
    pub commit: String,
    pub introduced_by: String,
}

pub fn applied_document(
    conn: &Connection,
    git: &Git<'_>,
    require_signed: bool,
    file: &str,
) -> Result<AppliedDocument> {
    let commit = store::applied_commit(conn)?.context(
        "this system has applied no config repo commit yet; fleet documents are read from the applied commit",
    )?;
    let path = fleet_document_path(Path::new(""), file);
    let shown = path.display().to_string();
    let tree = git.tree(&commit, crate::pipeline::CONFIG_DIR)?;
    if let Some(problem) = tree.problems.iter().find(|p| Path::new(&p.path) == path) {
        anyhow::bail!("{}: {}", problem.path, problem.message);
    }
    let text = tree
        .files
        .into_iter()
        .find(|f| f.path == path)
        .with_context(|| format!("the applied commit {commit} has no {shown}"))?
        .text;
    let introduced_by = git
        .last_change(&commit, &shown)?
        .with_context(|| format!("no commit in the history of {commit} changed {shown}"))?;
    let identity = authority::identify(conn, &git.commit(&introduced_by)?, require_signed)?;
    let approved = store::approved_level(conn, &introduced_by)?;
    let needs = RequiredAuthority::Admin;
    anyhow::ensure!(
        identity.authorizes.is_some_and(|a| a >= needs) || approved.is_some_and(|a| a >= needs),
        "{shown} was last changed by {introduced_by}, which carries no `admin` authority; change it in a commit signed by a bound signer"
    );
    Ok(AppliedDocument {
        text,
        path,
        commit,
        introduced_by,
    })
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
#[schemars(description = "Outcome of validating one fleet-wide document under `config/_fleet/`.")]
pub enum FleetDocumentStatus {
    #[schemars(description = "The document parsed and passed every check.")]
    Valid,
    #[schemars(description = "The document failed validation; `errors` lists every problem.")]
    Invalid,
    #[schemars(description = "The checkout has no such document; nothing was checked.")]
    Absent,
}

#[derive::snake_aliases]
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct FleetDocumentCheck {
    #[schemars(description = "File name under `config/_fleet/`.")]
    pub file: String,
    pub status: FleetDocumentStatus,
    #[schemars(description = "Every validation error, in document order. Empty unless `invalid`.")]
    pub errors: Vec<String>,
}

#[must_use]
pub fn check_source(doc: &FleetDocument, source: Option<&str>) -> FleetDocumentCheck {
    let (status, errors) = source.map_or_else(
        || (FleetDocumentStatus::Absent, Vec::new()),
        |src| {
            let errors = (doc.validate)(src);
            let status = if errors.is_empty() {
                FleetDocumentStatus::Valid
            } else {
                FleetDocumentStatus::Invalid
            };
            (status, errors)
        },
    );
    FleetDocumentCheck {
        file: doc.file.to_owned(),
        status,
        errors,
    }
}

#[must_use]
pub fn check_tree(tree: &crate::git::Tree) -> Vec<FleetDocumentCheck> {
    let mut checks: Vec<FleetDocumentCheck> = inventory::iter::<FleetDocument>
        .into_iter()
        .map(|doc| {
            let path = Path::new("config").join(FLEET_DIR).join(doc.file);
            let source = tree
                .files
                .iter()
                .find(|f| f.path == path)
                .map(|f| f.text.as_str());
            check_source(doc, source)
        })
        .collect();
    checks.sort_by(|a, b| a.file.cmp(&b.file));
    checks
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rejects_empty(src: &str) -> Vec<String> {
        if src.trim().is_empty() {
            vec!["empty".to_owned()]
        } else {
            Vec::new()
        }
    }

    const DOC: FleetDocument = FleetDocument {
        file: "sample.toml",
        validate: rejects_empty,
    };

    #[test]
    fn an_absent_document_is_reported_not_failed() {
        let check = check_source(&DOC, None);
        assert_eq!(check.status, FleetDocumentStatus::Absent);
        assert!(check.errors.is_empty());
    }

    #[test]
    fn validator_errors_mark_the_document_invalid() {
        let check = check_source(&DOC, Some("  "));
        assert_eq!(check.status, FleetDocumentStatus::Invalid);
        assert_eq!(check.errors, vec!["empty".to_owned()]);
        assert_eq!(
            check_source(&DOC, Some("x = 1")).status,
            FleetDocumentStatus::Valid
        );
    }

    #[test]
    fn documents_live_under_the_fleet_dir() {
        let path = fleet_document_path(Path::new("/repo"), "rollout.toml");
        assert_eq!(path, Path::new("/repo/config/_fleet/rollout.toml"));
    }
}
