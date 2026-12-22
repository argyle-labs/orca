use anyhow::{Context, Result, ensure};
use derive_tool::orca_tool;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::code_roots::{CodeRoot, CodeRoots, relative_display, result_cap, walk_files};

const DEFAULT_MAX_RESULTS: u32 = 500;

#[derive::orca_struct(args)]
#[serde(rename_all = "camelCase", default)]
#[derive(Debug)]
pub struct CodeFilesArgs {
    #[orca(
        description = "Glob over root-relative paths, gitignore syntax: `*.rs` matches at any depth, `projects/**/lib.rs` is anchored."
    )]
    pub glob: String,
    #[arg(long)]
    #[orca(description = "Skip paths matching these globs (gitignore syntax).")]
    pub exclude: Vec<String>,
    #[arg(long)]
    #[orca(description = "Maximum files to return (1-2000, default 500).")]
    pub max_results: Option<u32>,
    #[arg(long)]
    #[orca(description = "Code roots to search, by name. Default: every configured root.")]
    pub root: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct CodeFile {
    pub root: String,
    #[schemars(description = "Path relative to the root, `/`-separated.")]
    pub path: String,
    pub size: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct CodeFilesOutput {
    pub files: Vec<CodeFile>,
    #[schemars(description = "True when the result cap stopped the walk early.")]
    pub truncated: bool,
}

pub fn find(roots: &[&CodeRoot], args: &CodeFilesArgs) -> Result<CodeFilesOutput> {
    ensure!(!args.glob.trim().is_empty(), "glob must not be empty");
    let cap = result_cap(args.max_results, DEFAULT_MAX_RESULTS)?;
    let include = [args.glob.clone()];
    let mut files = Vec::new();
    for root in roots {
        for entry in walk_files(&root.path, &include, &args.exclude)? {
            if files.len() >= cap {
                return Ok(CodeFilesOutput {
                    files,
                    truncated: true,
                });
            }
            files.push(CodeFile {
                root: root.name.clone(),
                path: relative_display(&root.path, entry.path()),
                size: entry.metadata().map_or(0, |m| m.len()),
            });
        }
    }
    Ok(CodeFilesOutput {
        files,
        truncated: false,
    })
}

#[orca_tool(
    domain = "code",
    verb = "files",
    role = "admin",
    dev_only = true,
    local_only = true,
    execute_gated = false,
    risk = "low",
    description = "Find files under the configured code roots by glob. Honors .gitignore and returns typed paths (root, path, size), capped by maxResults. Dev mode only."
)]
async fn code_files(args: CodeFilesArgs, _ctx: &contract::ToolCtx) -> Result<CodeFilesOutput> {
    tokio::task::spawn_blocking(move || {
        let roots = CodeRoots::load()?;
        let selected = roots.select(&args.root)?;
        find(&selected, &args)
    })
    .await
    .context("code.files worker failed")?
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> Result<(tempfile::TempDir, CodeRoot)> {
        let dir = tempfile::tempdir()?;
        std::fs::create_dir_all(dir.path().join("projects/mesh/src"))?;
        std::fs::write(dir.path().join("projects/mesh/src/listener.rs"), "x")?;
        std::fs::write(dir.path().join("projects/mesh/src/lib.rs"), "xy")?;
        std::fs::write(dir.path().join("README.md"), "")?;
        std::fs::write(dir.path().join("target.rs"), "")?;
        std::fs::write(dir.path().join(".gitignore"), "target.rs\n")?;
        let root = CodeRoot {
            name: "fx".to_owned(),
            path: dir.path().to_path_buf(),
        };
        Ok((dir, root))
    }

    fn args(glob: &str) -> CodeFilesArgs {
        CodeFilesArgs {
            glob: glob.to_owned(),
            ..CodeFilesArgs::default()
        }
    }

    #[test]
    fn globs_match_at_any_depth_and_respect_gitignore() -> Result<()> {
        let (_dir, root) = fixture()?;
        let out = find(&[&root], &args("*.rs"))?;
        let found: Vec<(&str, u64)> = out
            .files
            .iter()
            .map(|f| (f.path.as_str(), f.size))
            .collect();
        assert_eq!(
            found,
            vec![
                ("projects/mesh/src/lib.rs", 2),
                ("projects/mesh/src/listener.rs", 1)
            ]
        );
        let named = find(&[&root], &args("*listener*"))?;
        assert_eq!(named.files.len(), 1);
        Ok(())
    }

    #[test]
    fn excludes_and_the_cap_apply() -> Result<()> {
        let (_dir, root) = fixture()?;
        let excluded = CodeFilesArgs {
            exclude: vec!["lib.rs".into()],
            ..args("*.rs")
        };
        assert_eq!(find(&[&root], &excluded)?.files.len(), 1);
        let capped = CodeFilesArgs {
            max_results: Some(1),
            ..args("*.rs")
        };
        let out = find(&[&root], &capped)?;
        assert_eq!(out.files.len(), 1);
        assert!(out.truncated);
        assert!(find(&[&root], &args(" ")).is_err());
        Ok(())
    }
}
