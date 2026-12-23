use std::path::{Path, PathBuf};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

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

pub fn check_checkout(repo_root: &Path) -> anyhow::Result<Vec<FleetDocumentCheck>> {
    let mut checks = Vec::new();
    for doc in inventory::iter::<FleetDocument> {
        let path = fleet_document_path(repo_root, doc.file);
        let source = match std::fs::read_to_string(&path) {
            Ok(src) => Some(src),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => return Err(anyhow::anyhow!("read {}: {e}", path.display())),
        };
        checks.push(check_source(doc, source.as_deref()));
    }
    checks.sort_by(|a, b| a.file.cmp(&b.file));
    Ok(checks)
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
