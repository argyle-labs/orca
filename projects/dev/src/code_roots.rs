use std::collections::HashSet;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail, ensure};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

pub const CONFIG_NOUN: &str = "dev";
pub const CONFIG_NAME: &str = "code_roots";
pub const SOURCE_CHECKOUT_ROOT: &str = "orca";
pub const MAX_RESULTS_CEILING: u32 = 2000;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CodeRoot {
    pub name: String,
    pub path: PathBuf,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct CodeRootsRow {
    roots: Vec<CodeRoot>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CodeRoots(Vec<CodeRoot>);

impl CodeRoots {
    pub fn new(roots: Vec<CodeRoot>) -> Result<Self> {
        ensure!(
            !roots.is_empty(),
            "code roots: at least one root is required"
        );
        let mut names = HashSet::new();
        for root in &roots {
            ensure!(
                !root.name.trim().is_empty(),
                "code roots: a root has an empty name"
            );
            ensure!(
                names.insert(root.name.as_str()),
                "code roots: duplicate root name `{}`",
                root.name
            );
            ensure!(
                root.path.is_absolute(),
                "code roots: root `{}` path `{}` is not absolute",
                root.name,
                root.path.display()
            );
        }
        Ok(Self(roots))
    }

    #[must_use]
    pub fn source_checkout() -> Self {
        let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
        let checkout = manifest.ancestors().nth(2).unwrap_or(manifest);
        Self(vec![CodeRoot {
            name: SOURCE_CHECKOUT_ROOT.to_owned(),
            path: checkout.to_path_buf(),
        }])
    }

    pub fn parse(json: &str) -> Result<Self> {
        let row: CodeRootsRow = serde_json::from_str(json).with_context(|| {
            format!("config {CONFIG_NOUN}/{CONFIG_NAME} is not a valid code roots row")
        })?;
        let roots = row
            .roots
            .into_iter()
            .map(|r| CodeRoot {
                path: PathBuf::from(utils::path::expand_tilde(&r.path.to_string_lossy())),
                name: r.name,
            })
            .collect();
        Self::new(roots)
    }

    pub fn load() -> Result<Self> {
        let row = db::pool::with_pooled_or_open(|conn| {
            db::config_store::get(conn, CONFIG_NOUN, CONFIG_NAME)
        })?;
        row.map_or_else(|| Ok(Self::source_checkout()), |r| Self::parse(&r.json))
    }

    pub fn select(&self, names: &[String]) -> Result<Vec<&CodeRoot>> {
        if names.is_empty() {
            return Ok(self.0.iter().collect());
        }
        names
            .iter()
            .map(|name| {
                self.0.iter().find(|r| &r.name == name).ok_or_else(|| {
                    let known: Vec<&str> = self.0.iter().map(|r| r.name.as_str()).collect();
                    anyhow::anyhow!(
                        "unknown code root `{name}`; known roots: {}",
                        known.join(", ")
                    )
                })
            })
            .collect()
    }
}

pub struct RootWalk {
    walk: ignore::Walk,
    include: Option<ignore::gitignore::Gitignore>,
}

impl std::fmt::Debug for RootWalk {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RootWalk")
            .field("include", &self.include)
            .finish_non_exhaustive()
    }
}

impl Iterator for RootWalk {
    type Item = ignore::DirEntry;

    fn next(&mut self) -> Option<Self::Item> {
        loop {
            let Ok(entry) = self.walk.next()? else {
                continue;
            };
            if !entry.file_type().is_some_and(|t| t.is_file()) {
                continue;
            }
            let included = self.include.as_ref().is_none_or(|globs| {
                globs
                    .matched_path_or_any_parents(entry.path(), false)
                    .is_ignore()
            });
            if included {
                return Some(entry);
            }
        }
    }
}

pub fn walk_files(root: &Path, include: &[String], exclude: &[String]) -> Result<RootWalk> {
    let mut overrides = ignore::overrides::OverrideBuilder::new(root);
    for glob in exclude {
        overrides
            .add(&format!("!{glob}"))
            .with_context(|| format!("invalid exclude glob `{glob}`"))?;
    }
    let overrides = overrides.build().context("build exclude globs")?;
    let include = if include.is_empty() {
        None
    } else {
        let mut globs = ignore::gitignore::GitignoreBuilder::new(root);
        for glob in include {
            globs
                .add_line(None, glob)
                .with_context(|| format!("invalid include glob `{glob}`"))?;
        }
        Some(globs.build().context("build include globs")?)
    };
    let walk = ignore::WalkBuilder::new(root)
        .require_git(false)
        .overrides(overrides)
        .sort_by_file_path(Ord::cmp)
        .build();
    Ok(RootWalk { walk, include })
}

pub fn result_cap(requested: Option<u32>, default: u32) -> Result<usize> {
    let cap = requested.unwrap_or(default);
    if !(1..=MAX_RESULTS_CEILING).contains(&cap) {
        bail!("maxResults must be between 1 and {MAX_RESULTS_CEILING}, got {cap}");
    }
    usize::try_from(cap).context("maxResults does not fit this platform")
}

#[must_use]
pub fn relative_display(root: &Path, path: &Path) -> String {
    let rel = path.strip_prefix(root).unwrap_or(path);
    rel.components()
        .map(|c| c.as_os_str().to_string_lossy())
        .collect::<Vec<_>>()
        .join("/")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_stored_row_is_validated_into_roots() -> Result<()> {
        let roots = CodeRoots::parse(r#"{"roots":[{"name":"a","path":"/srv/a"}]}"#)?;
        assert_eq!(roots.select(&[])?.len(), 1);
        assert!(CodeRoots::parse(r#"{"roots":[]}"#).is_err());
        assert!(CodeRoots::parse(r#"{"roots":[{"name":"a","path":"rel"}]}"#).is_err());
        assert!(
            CodeRoots::parse(r#"{"roots":[{"name":"a","path":"/x"},{"name":"a","path":"/y"}]}"#)
                .is_err()
        );
        assert!(CodeRoots::parse(r#"{"roots":[],"extra":1}"#).is_err());
        Ok(())
    }

    #[test]
    fn selecting_an_unknown_root_names_the_known_ones() -> Result<()> {
        let roots = CodeRoots::new(vec![CodeRoot {
            name: "orca".into(),
            path: "/srv/orca".into(),
        }])?;
        let err = roots
            .select(&["nope".to_owned()])
            .err()
            .map(|e| e.to_string());
        assert_eq!(
            err.as_deref(),
            Some("unknown code root `nope`; known roots: orca")
        );
        Ok(())
    }

    #[test]
    fn the_default_root_is_the_source_checkout() -> Result<()> {
        let roots = CodeRoots::source_checkout();
        let selected = roots.select(&[])?;
        let root = selected.first().context("one default root")?;
        assert_eq!(root.name, SOURCE_CHECKOUT_ROOT);
        assert!(root.path.join("Cargo.toml").exists());
        Ok(())
    }

    #[test]
    fn result_caps_are_bounded() {
        assert!(result_cap(Some(0), 10).is_err());
        assert!(result_cap(Some(MAX_RESULTS_CEILING + 1), 10).is_err());
        assert_eq!(result_cap(None, 10).ok(), Some(10));
    }
}
