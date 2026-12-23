use std::path::Path;
use std::time::Instant;

use anyhow::{Context, Result, ensure};
use derive_tool::orca_tool;
use grep_matcher::Matcher;
use grep_regex::{RegexMatcher, RegexMatcherBuilder};
use grep_searcher::{
    BinaryDetection, Searcher, SearcherBuilder, Sink, SinkContext, SinkContextKind, SinkMatch,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::file_filter::{EntryFacts, EntryType, FileFilter, facts, facts_of};
use crate::file_kind::{FileKind, KindMismatch, KindReport, detect};
use crate::root_scan::{RootScan, RootSelection, RootTool, ScanResults, scan_roots};
use crate::search_roots::{
    WalkSpec, check_globs, open_regular, relative_display, result_cap, walk,
};

const DEFAULT_MAX_RESULTS: u32 = 200;
const MAX_CONTEXT_LINES: u8 = 10;
const PREVIEW_CHARS: usize = 400;
const HEAP_LIMIT_BYTES: usize = 8 * 1024 * 1024;
pub const DEFAULT_MAX_FILE_SIZE: u64 = 16 * 1024 * 1024;
pub const MAX_FILE_SIZE_CEILING: u64 = 256 * 1024 * 1024;

#[derive::orca_struct(args)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
#[orca(description = "How `pattern` is interpreted.")]
pub enum PatternMode {
    #[default]
    #[orca(description = "Match the pattern text exactly.")]
    Literal,
    #[orca(description = "Treat the pattern as a Rust regex.")]
    Regex,
}

#[derive::orca_struct(args)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
#[orca(description = "Case matching.")]
pub enum CaseMode {
    #[default]
    #[orca(description = "Insensitive unless the pattern contains an uppercase letter.")]
    Smart,
    #[orca(description = "Case must match exactly.")]
    Sensitive,
    #[orca(description = "Case is ignored.")]
    Insensitive,
}

#[derive::orca_struct(args)]
#[serde(rename_all = "camelCase", default)]
#[derive(Debug, Clone)]
pub struct CodeSearchArgs {
    #[orca(description = "Text or regex to find.")]
    pub pattern: String,
    #[arg(long, default_value = "literal")]
    #[orca(description = "`literal` (default) or `regex`.")]
    pub mode: PatternMode,
    #[arg(long, default_value = "smart")]
    #[orca(description = "`smart` (default), `sensitive` or `insensitive`.")]
    pub case: CaseMode,
    #[arg(long)]
    #[orca(description = "Only search files matching these globs (gitignore syntax).")]
    pub include: Vec<String>,
    #[arg(long)]
    #[orca(description = "Skip files matching these globs (gitignore syntax).")]
    pub exclude: Vec<String>,
    #[command(flatten)]
    #[serde(flatten)]
    pub filter: FileFilter,
    #[arg(long)]
    #[orca(
        description = "Skip files larger than this many bytes (1 to 268435456, default 16777216)."
    )]
    pub max_file_size: Option<u64>,
    #[arg(long)]
    #[orca(description = "Lines of context before and after each match (0-10, default 0).")]
    pub context: Option<u8>,
    #[arg(long)]
    #[orca(description = "Maximum matches to return (1-2000, default 200).")]
    pub max_results: Option<u32>,
    #[command(flatten)]
    #[serde(flatten)]
    pub roots: RootSelection,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ContextLine {
    pub line: u64,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct CodeMatch {
    pub root: String,
    #[schemars(description = "Path relative to the root, `/`-separated.")]
    pub path: String,
    pub line: u64,
    #[schemars(description = "1-based byte column of the first match on the line.")]
    pub column: u64,
    pub preview: String,
    pub before: Vec<ContextLine>,
    pub after: Vec<ContextLine>,
    pub kind: FileKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind_mismatch: Option<KindMismatch>,
}

pub type CodeSearchOutput = ScanResults<CodeMatch>;

#[derive(Debug, Clone)]
pub struct CodeQuery {
    matcher: RegexMatcher,
    walk: WalkSpec,
    filter: FileFilter,
    context: usize,
    max_file_size: u64,
    heap_limit: usize,
}

impl CodeQuery {
    pub fn from_args(args: &CodeSearchArgs) -> Result<Self> {
        ensure!(!args.pattern.is_empty(), "pattern must not be empty");
        args.filter.validate()?;
        check_globs(args.include.iter().chain(&args.exclude))?;
        let max_file_size = args.max_file_size.unwrap_or(DEFAULT_MAX_FILE_SIZE);
        ensure!(
            (1..=MAX_FILE_SIZE_CEILING).contains(&max_file_size),
            "maxFileSize must be between 1 and {MAX_FILE_SIZE_CEILING}, got {max_file_size}"
        );
        let context = args.context.unwrap_or(0);
        ensure!(
            context <= MAX_CONTEXT_LINES,
            "context must be at most {MAX_CONTEXT_LINES} lines, got {context}"
        );
        let mut builder = RegexMatcherBuilder::new();
        builder
            .fixed_strings(args.mode == PatternMode::Literal)
            .case_smart(args.case == CaseMode::Smart)
            .case_insensitive(args.case == CaseMode::Insensitive);
        let matcher = builder
            .build(&args.pattern)
            .with_context(|| format!("invalid pattern `{}`", args.pattern))?;
        Ok(Self {
            matcher,
            walk: WalkSpec {
                include: args.include.clone(),
                exclude: args.exclude.clone(),
                deadline: None,
            },
            filter: args.filter.clone(),
            context: usize::from(context),
            max_file_size,
            heap_limit: HEAP_LIMIT_BYTES,
        })
    }

    fn admits(&self, facts: &EntryFacts) -> bool {
        facts.size <= self.max_file_size && self.filter.admits(EntryType::File, facts)
    }

    #[must_use]
    pub const fn with_deadline(mut self, deadline: Option<Instant>) -> Self {
        self.walk.deadline = deadline;
        self
    }
}

pub fn search(
    root: &str,
    path: &Path,
    query: &CodeQuery,
    cap: usize,
) -> Result<RootScan<CodeMatch>> {
    let mut searcher = SearcherBuilder::new()
        .line_number(true)
        .before_context(query.context)
        .after_context(query.context)
        .binary_detection(BinaryDetection::quit(b'\x00'))
        .heap_limit(Some(query.heap_limit))
        .build();
    let mut matches = Vec::new();
    let mut entries = walk(path, &query.walk)?;
    let mut truncated = false;
    for entry in entries.by_ref() {
        if matches.len() >= cap {
            truncated = true;
            break;
        }
        let Some(walked) = facts(&entry) else {
            continue;
        };
        if !query.admits(&walked) {
            continue;
        }
        let Some(mut file) = open_regular(entry.path()) else {
            continue;
        };
        let Ok(meta) = file.metadata() else { continue };
        if !query.admits(&facts_of(&meta)) {
            continue;
        }
        let Ok(kind) = detect(entry.path(), &mut file) else {
            continue;
        };
        if !query.filter.admits_kind(&kind) {
            continue;
        }
        let mut sink = MatchSink {
            matcher: &query.matcher,
            root,
            path: relative_display(path, entry.path()),
            kind,
            pending_before: Vec::new(),
            matches: &mut matches,
            cap,
        };
        if let Err(e) = searcher.search_file(&query.matcher, &file, &mut sink) {
            tracing::debug!(path = %entry.path().display(), "code.search skipped file: {e}");
        }
    }
    Ok(RootScan {
        truncated: truncated || matches.len() >= cap,
        items: matches,
        timed_out: entries.timed_out(),
    })
}

struct MatchSink<'a> {
    matcher: &'a RegexMatcher,
    root: &'a str,
    path: String,
    kind: KindReport,
    pending_before: Vec<ContextLine>,
    matches: &'a mut Vec<CodeMatch>,
    cap: usize,
}

impl Sink for MatchSink<'_> {
    type Error = std::io::Error;

    fn matched(&mut self, _searcher: &Searcher, mat: &SinkMatch<'_>) -> Result<bool, Self::Error> {
        let bytes = mat.bytes();
        let column = self
            .matcher
            .find(bytes)
            .map_err(std::io::Error::other)?
            .map_or(1, |m| {
                u64::try_from(m.start())
                    .unwrap_or(u64::MAX)
                    .saturating_add(1)
            });
        self.matches.push(CodeMatch {
            root: self.root.to_owned(),
            path: self.path.clone(),
            line: mat.line_number().unwrap_or(0),
            column,
            preview: preview(bytes),
            before: std::mem::take(&mut self.pending_before),
            after: Vec::new(),
            kind: self.kind.kind,
            kind_mismatch: self.kind.mismatch,
        });
        Ok(self.matches.len() < self.cap)
    }

    fn context(
        &mut self,
        _searcher: &Searcher,
        ctx: &SinkContext<'_>,
    ) -> Result<bool, Self::Error> {
        let line = ContextLine {
            line: ctx.line_number().unwrap_or(0),
            text: preview(ctx.bytes()),
        };
        match ctx.kind() {
            SinkContextKind::After => {
                if let Some(last) = self.matches.last_mut() {
                    last.after.push(line);
                }
            }
            SinkContextKind::Before | SinkContextKind::Other => self.pending_before.push(line),
        }
        Ok(true)
    }
}

fn preview(bytes: &[u8]) -> String {
    let text = String::from_utf8_lossy(bytes);
    let line = text.trim_end_matches(['\n', '\r']);
    line.chars().take(PREVIEW_CHARS).collect()
}

#[orca_tool(
    domain = "code",
    verb = "search",
    id = "01a29bf4-3e2e-7e43-a4f6-7c4f55ba1f7d",
    role = "admin",
    dev_only = true,
    description = "Search file contents under the configured search roots in-process (ripgrep engine), with size, modification-time and content-detected kind filters. Includes hidden files, honors .gitignore, reads only regular files, skips binary and oversized files, never follows symlinks or crosses into another filesystem, skips /proc, /sys and /dev. Returns typed matches (root, path, line, column, preview, context, kind), capped by maxResults. Every root has a wall-clock budget. Network (mount) roots are searched on the member that mounts them, only when opted in; unhealthy mounts are reported unavailable. Dev mode only."
)]
async fn code_search(args: CodeSearchArgs, ctx: &contract::ToolCtx) -> Result<CodeSearchOutput> {
    let cap = result_cap(args.max_results, DEFAULT_MAX_RESULTS)?;
    let query = CodeQuery::from_args(&args)?;
    scan_roots(&SearchJob { args, query }, cap, ctx).await
}

#[derive(Debug, Clone)]
struct SearchJob {
    args: CodeSearchArgs,
    query: CodeQuery,
}

impl RootTool for SearchJob {
    type Hit = CodeMatch;
    type PeerArgs = CodeSearchArgs;
    const TOOL: &'static str = "code.search";

    fn selection(&self) -> &RootSelection {
        &self.args.roots
    }

    fn peer_args(&self, root: &str, remaining: usize) -> CodeSearchArgs {
        CodeSearchArgs {
            roots: self.args.roots.only(root),
            max_results: u32::try_from(remaining).ok(),
            ..self.args.clone()
        }
    }

    fn scan(
        &self,
        root: &str,
        path: &Path,
        cap: usize,
        deadline: Option<Instant>,
    ) -> Result<RootScan<CodeMatch>> {
        search(root, path, &self.query.clone().with_deadline(deadline), cap)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> Result<tempfile::TempDir> {
        let dir = tempfile::tempdir()?;
        std::fs::create_dir_all(dir.path().join("src"))?;
        std::fs::write(
            dir.path().join("src/lib.rs"),
            "fn alpha() {}\nfn beta() {}\nfn Alpha_two() {}\nlet x = a.b;\n",
        )?;
        std::fs::write(dir.path().join("notes.md"), "alpha in docs\n")?;
        std::fs::write(dir.path().join("ignored.rs"), "fn alpha() {}\n")?;
        std::fs::write(dir.path().join(".gitignore"), "ignored.rs\n")?;
        std::fs::write(dir.path().join("blob.bin"), b"alpha\x00\x01\x02")?;
        Ok(dir)
    }

    fn args(pattern: &str) -> CodeSearchArgs {
        CodeSearchArgs {
            pattern: pattern.to_owned(),
            ..CodeSearchArgs::default()
        }
    }

    fn run(dir: &Path, args: &CodeSearchArgs) -> Result<RootScan<CodeMatch>> {
        let cap = result_cap(args.max_results, DEFAULT_MAX_RESULTS)?;
        search("fx", dir, &CodeQuery::from_args(args)?, cap)
    }

    #[test]
    fn smart_case_literal_search_respects_gitignore_and_skips_binaries() -> Result<()> {
        let dir = fixture()?;
        let out = run(dir.path(), &args("alpha"))?;
        let paths: Vec<(&str, u64, u64)> = out
            .items
            .iter()
            .map(|m| (m.path.as_str(), m.line, m.column))
            .collect();
        assert_eq!(
            paths,
            vec![
                ("notes.md", 1, 1),
                ("src/lib.rs", 1, 4),
                ("src/lib.rs", 3, 4)
            ]
        );
        assert_eq!(out.items.first().map(|m| m.kind), Some(FileKind::Document));
        assert_eq!(out.items.get(1).map(|m| m.kind), Some(FileKind::Code));
        assert!(!out.truncated);
        Ok(())
    }

    #[test]
    fn literal_mode_does_not_interpret_regex_syntax() -> Result<()> {
        let dir = fixture()?;
        assert_eq!(run(dir.path(), &args("a.b"))?.items.len(), 1);
        let regex = CodeSearchArgs {
            mode: PatternMode::Regex,
            ..args("fn [ab]")
        };
        assert_eq!(run(dir.path(), &regex)?.items.len(), 3);
        Ok(())
    }

    #[test]
    fn case_globs_and_kind_narrow_the_search() -> Result<()> {
        let dir = fixture()?;
        let sensitive = CodeSearchArgs {
            case: CaseMode::Sensitive,
            include: vec!["*.rs".into()],
            ..args("alpha")
        };
        assert_eq!(run(dir.path(), &sensitive)?.items.len(), 1);
        let excluded = CodeSearchArgs {
            exclude: vec!["*.md".into()],
            ..args("alpha")
        };
        assert!(
            run(dir.path(), &excluded)?
                .items
                .iter()
                .all(|m| m.path != "notes.md")
        );
        let docs_only = CodeSearchArgs {
            filter: FileFilter {
                kind: vec![FileKind::Document],
                ..FileFilter::default()
            },
            ..args("alpha")
        };
        assert_eq!(run(dir.path(), &docs_only)?.items.len(), 1);
        Ok(())
    }

    #[test]
    fn context_lines_and_the_cap_are_reported() -> Result<()> {
        let dir = fixture()?;
        let with_context = CodeSearchArgs {
            context: Some(1),
            include: vec!["src/**".into()],
            ..args("beta")
        };
        let out = run(dir.path(), &with_context)?;
        let m = out.items.first().context("one match")?;
        assert_eq!(
            m.before.first().map(|l| l.text.as_str()),
            Some("fn alpha() {}")
        );
        assert_eq!(m.after.first().map(|l| l.line), Some(3));
        let capped = CodeSearchArgs {
            max_results: Some(1),
            ..args("alpha")
        };
        let out = run(dir.path(), &capped)?;
        assert_eq!(out.items.len(), 1);
        assert!(out.truncated);
        Ok(())
    }

    #[test]
    fn hidden_files_are_searched() -> Result<()> {
        let dir = fixture()?;
        std::fs::write(dir.path().join(".env"), "alpha=1\n")?;
        let out = run(dir.path(), &args("alpha"))?;
        assert!(out.items.iter().any(|m| m.path == ".env"));
        Ok(())
    }

    #[test]
    fn oversized_files_and_overlong_lines_are_skipped_not_buffered() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let long_line = format!("{}needle\n", "x".repeat(256 * 1024));
        std::fs::write(dir.path().join("long.txt"), &long_line)?;
        std::fs::write(dir.path().join("short.txt"), "needle\n")?;
        let mut query = CodeQuery::from_args(&args("needle"))?;
        query.heap_limit = 128 * 1024;
        let out = search("fx", dir.path(), &query, 10)?;
        let paths: Vec<&str> = out.items.iter().map(|m| m.path.as_str()).collect();
        assert_eq!(paths, vec!["short.txt"]);
        let small = CodeSearchArgs {
            max_file_size: Some(8),
            ..args("needle")
        };
        let out = run(dir.path(), &small)?;
        assert_eq!(out.items.len(), 1);
        Ok(())
    }

    #[test]
    fn special_files_do_not_hang_the_search() -> Result<()> {
        let dir = fixture()?;
        nix::unistd::mkfifo(&dir.path().join("pipe.txt"), nix::sys::stat::Mode::S_IRWXU)?;
        let _listener = std::os::unix::net::UnixListener::bind(dir.path().join("sock.txt"))?;
        let out = run(dir.path(), &args("alpha"))?;
        assert!(
            out.items
                .iter()
                .all(|m| m.path != "pipe.txt" && m.path != "sock.txt")
        );
        Ok(())
    }

    #[test]
    fn invalid_args_are_refused() {
        assert!(
            CodeQuery::from_args(&CodeSearchArgs {
                max_file_size: Some(MAX_FILE_SIZE_CEILING + 1),
                ..args("x")
            })
            .is_err()
        );
        assert!(
            CodeQuery::from_args(&CodeSearchArgs {
                include: vec!["../x".into()],
                ..args("x")
            })
            .is_err()
        );
        assert!(CodeQuery::from_args(&args("")).is_err());
        assert!(
            CodeQuery::from_args(&CodeSearchArgs {
                context: Some(11),
                ..args("x")
            })
            .is_err()
        );
        assert!(
            CodeQuery::from_args(&CodeSearchArgs {
                mode: PatternMode::Regex,
                ..args("(")
            })
            .is_err()
        );
    }
}
