use std::collections::BTreeMap;
use std::path::Path;

use anyhow::{Context, Result};
use tool_registry::resource::SinceBaseline;

const PLACEHOLDER_VERSION: &str = "0.0.0";

pub fn stamp(dir: &Path, fields: &SinceBaseline, version: &str) -> Result<usize> {
    anyhow::ensure!(
        version != PLACEHOLDER_VERSION,
        "refusing to stamp spec/since at the placeholder version {PLACEHOLDER_VERSION}"
    );
    let mut by_owner: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for path in fields.keys() {
        let owner = path.split('.').next().unwrap_or(path);
        by_owner.entry(owner).or_default().push(path);
    }
    let mut stamped = 0;
    for (owner, paths) in by_owner {
        let file = dir.join(format!("{owner}.json"));
        let mut entries: SinceBaseline = if file.exists() {
            let text = std::fs::read_to_string(&file)
                .with_context(|| format!("read {}", file.display()))?;
            serde_json::from_str(&text).with_context(|| format!("parse {}", file.display()))?
        } else {
            SinceBaseline::new()
        };
        let before = entries.len();
        for path in paths {
            entries
                .entry(path.to_owned())
                .or_insert_with(|| version.to_owned());
        }
        if entries.len() == before {
            continue;
        }
        stamped += entries.len() - before;
        std::fs::write(&file, serde_json::to_string_pretty(&entries)? + "\n")
            .with_context(|| format!("write {}", file.display()))?;
    }
    Ok(stamped)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fields(paths: &[&str]) -> SinceBaseline {
        paths
            .iter()
            .map(|path| ((*path).to_owned(), String::new()))
            .collect()
    }

    fn read(dir: &Path, owner: &str) -> SinceBaseline {
        let text = std::fs::read_to_string(dir.join(format!("{owner}.json"))).unwrap();
        serde_json::from_str(&text).unwrap()
    }

    #[test]
    fn stamps_only_unrecorded_fields_at_the_given_version() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("Old.json"),
            "{\n  \"Old.kept\": \"0.1.0\"\n}\n",
        )
        .unwrap();
        let stamped = stamp(
            dir.path(),
            &fields(&["Old.kept", "Old.added", "New.id"]),
            "0.2.28",
        )
        .unwrap();
        assert_eq!(stamped, 2);
        let old = read(dir.path(), "Old");
        assert_eq!(old["Old.kept"], "0.1.0");
        assert_eq!(old["Old.added"], "0.2.28");
        assert_eq!(read(dir.path(), "New")["New.id"], "0.2.28");
    }

    #[test]
    fn leaves_fully_recorded_files_untouched() {
        let dir = tempfile::tempdir().unwrap();
        let text = "{\"Old.kept\":\"0.1.0\"}";
        std::fs::write(dir.path().join("Old.json"), text).unwrap();
        assert_eq!(
            stamp(dir.path(), &fields(&["Old.kept"]), "0.2.28").unwrap(),
            0
        );
        assert_eq!(
            std::fs::read_to_string(dir.path().join("Old.json")).unwrap(),
            text
        );
    }

    #[test]
    fn refuses_the_placeholder_version() {
        let dir = tempfile::tempdir().unwrap();
        assert!(stamp(dir.path(), &fields(&["New.id"]), "0.0.0").is_err());
        assert!(!dir.path().join("New.json").exists());
    }
}
