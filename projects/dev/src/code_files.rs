use std::path::Path;
use std::time::Instant;

use anyhow::{Result, ensure};
use derive_tool::orca_tool;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use utils::time::Timestamp;

use crate::file_filter::{EntryType, FileFilter, facts, facts_of};
use crate::file_kind::{FileKind, KindMismatch, detect};
use crate::root_scan::{RootScan, RootSelection, RootTool, ScanResults, scan_roots};
use crate::search_roots::{
    WalkSpec, check_globs, open_regular, relative_display, result_cap, walk,
};

const DEFAULT_MAX_RESULTS: u32 = 500;

#[derive::orca_struct(args)]
#[serde(rename_all = "camelCase", default)]
#[derive(Debug, Clone)]
pub struct CodeFilesArgs {
    #[orca(
        description = "Glob over root-relative paths, gitignore syntax: `*.rs` matches at any depth, `projects/**/lib.rs` is anchored. Omit to match every entry."
    )]
    pub glob: Option<String>,
    #[arg(long)]
    #[orca(description = "Skip paths matching these globs (gitignore syntax).")]
    pub exclude: Vec<String>,
    #[arg(long, default_value = "file")]
    #[orca(description = "`file` (default), `dir` or `any`.")]
    pub entry_type: EntryType,
    #[command(flatten)]
    #[serde(flatten)]
    pub filter: FileFilter,
    #[arg(long)]
    #[orca(description = "Maximum entries to return (1-2000, default 500).")]
    pub max_results: Option<u32>,
    #[command(flatten)]
    #[serde(flatten)]
    pub roots: RootSelection,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct CodeFile {
    pub root: String,
    #[schemars(description = "Path relative to the root, `/`-separated.")]
    pub path: String,
    pub entry_type: EntryType,
    pub size: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub modified: Option<Timestamp>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<FileKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind_mismatch: Option<KindMismatch>,
}

pub type CodeFilesOutput = ScanResults<CodeFile>;

pub fn find(
    root: &str,
    path: &Path,
    args: &CodeFilesArgs,
    cap: usize,
    deadline: Option<Instant>,
) -> Result<RootScan<CodeFile>> {
    let spec = WalkSpec {
        include: args.glob.iter().cloned().collect(),
        exclude: args.exclude.clone(),
        deadline,
    };
    let mut entries = walk(path, &spec)?;
    let mut items = Vec::new();
    let mut truncated = false;
    for entry in entries.by_ref() {
        let Some(walked) = facts(&entry) else {
            continue;
        };
        if !args.filter.admits(args.entry_type, &walked) {
            continue;
        }
        let (facts, report) = if walked.is_dir {
            (walked, None)
        } else {
            let Some(mut file) = open_regular(entry.path()) else {
                continue;
            };
            let Ok(meta) = file.metadata() else { continue };
            let opened = facts_of(&meta);
            if !args.filter.admits(args.entry_type, &opened) {
                continue;
            }
            (opened, detect(entry.path(), &mut file).ok())
        };
        if args.filter.wants_kind() && !report.is_some_and(|r| args.filter.admits_kind(&r)) {
            continue;
        }
        if items.len() >= cap {
            truncated = true;
            break;
        }
        items.push(CodeFile {
            root: root.to_owned(),
            path: relative_display(path, entry.path()),
            entry_type: if facts.is_dir {
                EntryType::Dir
            } else {
                EntryType::File
            },
            size: facts.size,
            modified: facts.modified,
            kind: report.map(|r| r.kind),
            kind_mismatch: report.and_then(|r| r.mismatch),
        });
    }
    Ok(RootScan {
        items,
        truncated,
        timed_out: entries.timed_out(),
    })
}

fn validate(args: &CodeFilesArgs) -> Result<()> {
    ensure!(
        args.glob.as_deref().is_none_or(|g| !g.trim().is_empty()),
        "glob must not be blank"
    );
    check_globs(args.glob.iter().chain(&args.exclude))?;
    args.filter.validate()
}

#[orca_tool(
    domain = "code",
    verb = "files",
    id = "01a29bf4-3e3a-7387-87f2-60bf71de8cff",
    role = "admin",
    dev_only = true,
    execute_gated = false,
    risk = "low",
    description = "Find files and directories under the configured search roots by glob, entry type, size, modification time and content-detected kind. Includes hidden files, honors .gitignore, lists only regular files and directories, never follows symlinks or crosses into another filesystem, skips /proc, /sys and /dev. Every root has a wall-clock budget. Network (mount) roots are searched on the member that mounts them, only when opted in; unhealthy mounts are reported unavailable. Dev mode only."
)]
async fn code_files(args: CodeFilesArgs, ctx: &contract::ToolCtx) -> Result<CodeFilesOutput> {
    validate(&args)?;
    let cap = result_cap(args.max_results, DEFAULT_MAX_RESULTS)?;
    scan_roots(&args, cap, ctx).await
}

impl RootTool for CodeFilesArgs {
    type Hit = CodeFile;
    type PeerArgs = Self;
    const TOOL: &'static str = "code.files";

    fn selection(&self) -> &RootSelection {
        &self.roots
    }

    fn peer_args(&self, root: &str, remaining: usize) -> Self {
        Self {
            roots: self.roots.only(root),
            max_results: u32::try_from(remaining).ok(),
            ..self.clone()
        }
    }

    fn scan(
        &self,
        root: &str,
        path: &Path,
        cap: usize,
        deadline: Option<Instant>,
    ) -> Result<RootScan<CodeFile>> {
        find(root, path, self, cap, deadline)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> Result<tempfile::TempDir> {
        let dir = tempfile::tempdir()?;
        std::fs::create_dir_all(dir.path().join("projects/mesh/src"))?;
        std::fs::write(dir.path().join("projects/mesh/src/listener.rs"), "x")?;
        std::fs::write(dir.path().join("projects/mesh/src/lib.rs"), "xy")?;
        std::fs::write(dir.path().join("README.md"), "")?;
        std::fs::write(dir.path().join("target.rs"), "")?;
        std::fs::write(dir.path().join(".gitignore"), "target.rs\n")?;
        std::fs::write(dir.path().join("cover.jpg"), b"\x89PNG\r\n\x1a\nxxxx")?;
        Ok(dir)
    }

    fn args(glob: Option<&str>) -> CodeFilesArgs {
        CodeFilesArgs {
            glob: glob.map(str::to_owned),
            ..CodeFilesArgs::default()
        }
    }

    fn run(dir: &Path, args: &CodeFilesArgs, cap: usize) -> Result<RootScan<CodeFile>> {
        find("fx", dir, args, cap, None)
    }

    #[test]
    fn globs_match_at_any_depth_and_respect_gitignore() -> Result<()> {
        let dir = fixture()?;
        let out = run(dir.path(), &args(Some("*.rs")), 10)?;
        let found: Vec<(&str, u64)> = out
            .items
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
        assert_eq!(
            run(dir.path(), &args(Some("*listener*")), 10)?.items.len(),
            1
        );
        Ok(())
    }

    #[test]
    fn entry_type_size_and_kind_filters_apply() -> Result<()> {
        let dir = fixture()?;
        let dirs = CodeFilesArgs {
            entry_type: EntryType::Dir,
            ..args(None)
        };
        let names: Vec<String> = run(dir.path(), &dirs, 10)?
            .items
            .into_iter()
            .map(|f| f.path)
            .collect();
        assert_eq!(
            names,
            vec!["projects", "projects/mesh", "projects/mesh/src"]
        );
        let big = CodeFilesArgs {
            filter: FileFilter {
                min_size: Some(2),
                ..FileFilter::default()
            },
            ..args(Some("*.rs"))
        };
        assert_eq!(run(dir.path(), &big, 10)?.items.len(), 1);
        let images = CodeFilesArgs {
            filter: FileFilter {
                kind: vec![FileKind::Image],
                ..FileFilter::default()
            },
            ..args(None)
        };
        let found = run(dir.path(), &images, 10)?.items;
        let cover = found.first().ok_or_else(|| anyhow::anyhow!("the image"))?;
        assert_eq!(found.len(), 1);
        assert_eq!(cover.kind, Some(FileKind::Image));
        assert_eq!(cover.kind_mismatch, None);
        Ok(())
    }

    #[test]
    fn special_files_are_not_listed() -> Result<()> {
        let dir = fixture()?;
        nix::unistd::mkfifo(&dir.path().join("pipe"), nix::sys::stat::Mode::S_IRWXU)?;
        let _listener = std::os::unix::net::UnixListener::bind(dir.path().join("sock"))?;
        let any = CodeFilesArgs {
            entry_type: EntryType::Any,
            ..args(None)
        };
        let names: Vec<String> = run(dir.path(), &any, 50)?
            .items
            .into_iter()
            .map(|f| f.path)
            .collect();
        assert!(
            !names.iter().any(|n| n == "pipe" || n == "sock"),
            "{names:?}"
        );
        assert!(names.iter().any(|n| n == ".gitignore"));
        Ok(())
    }

    #[test]
    fn excludes_and_the_cap_apply() -> Result<()> {
        let dir = fixture()?;
        let excluded = CodeFilesArgs {
            exclude: vec!["lib.rs".into()],
            ..args(Some("*.rs"))
        };
        assert_eq!(run(dir.path(), &excluded, 10)?.items.len(), 1);
        let out = run(dir.path(), &args(Some("*.rs")), 1)?;
        assert_eq!(out.items.len(), 1);
        assert!(out.truncated);
        assert!(validate(&args(Some(" "))).is_err());
        Ok(())
    }

    #[tokio::test]
    async fn every_root_is_reported() -> Result<()> {
        let dir = fixture()?;
        let ctx = contract::ToolCtx::new(std::sync::Arc::new(contract::config::Config::under(
            dir.path(),
        )));
        let policy = crate::root_scan::RootPolicy::new(false, None)?;
        let root = crate::search_roots::SearchRoot::local("fx", dir.path());
        let crate::root_scan::RootPlan::Local { path, .. } =
            crate::root_scan::plan(&root, policy, &ctx).await
        else {
            anyhow::bail!("a local root plans locally");
        };
        let scan = find("fx", &path, &args(Some("*.md")), 10, None)?;
        assert_eq!(
            scan.report("fx").status,
            crate::root_scan::RootStatus::Searched
        );
        Ok(())
    }
}
