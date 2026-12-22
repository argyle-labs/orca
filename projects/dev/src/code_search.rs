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

use crate::file_filter::{EntryType, FileFilter, facts};
use crate::file_kind::{FileKind, KindMismatch, KindReport, detect};
use crate::root_scan::{
    NetworkPolicy, RootPlan, RootReport, RootScan, RootStatus, on_peer, plan, run_local,
};
use crate::search_roots::{SearchRoots, WalkSpec, relative_display, result_cap, walk};

const DEFAULT_MAX_RESULTS: u32 = 200;
const MAX_CONTEXT_LINES: u8 = 10;
const PREVIEW_CHARS: usize = 400;
const TOOL: &str = "code.search";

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
    #[orca(description = "Lines of context before and after each match (0-10, default 0).")]
    pub context: Option<u8>,
    #[arg(long)]
    #[orca(description = "Maximum matches to return (1-2000, default 200).")]
    pub max_results: Option<u32>,
    #[arg(long)]
    #[orca(description = "Search roots, by name. Default: every configured root.")]
    pub root: Vec<String>,
    #[arg(long)]
    #[orca(description = "Also search network (mount) roots that are not searched by default.")]
    pub network: bool,
    #[arg(long)]
    #[orca(description = "Wall-clock budget per network root in seconds (1-600, default 30).")]
    pub network_timeout_secs: Option<u32>,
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

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct CodeSearchOutput {
    pub matches: Vec<CodeMatch>,
    #[schemars(description = "True when the result cap stopped the search early.")]
    pub truncated: bool,
    #[schemars(description = "What happened to each selected root.")]
    pub roots: Vec<RootReport>,
}

#[derive(Debug, Clone)]
pub struct CodeQuery {
    matcher: RegexMatcher,
    walk: WalkSpec,
    filter: FileFilter,
    context: usize,
}

impl CodeQuery {
    pub fn from_args(args: &CodeSearchArgs) -> Result<Self> {
        ensure!(!args.pattern.is_empty(), "pattern must not be empty");
        args.filter.validate()?;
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
        })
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
        .build();
    let mut matches = Vec::new();
    let mut entries = walk(path, &query.walk)?;
    let mut truncated = false;
    for entry in entries.by_ref() {
        if matches.len() >= cap {
            truncated = true;
            break;
        }
        let Some(facts) = facts(&entry) else { continue };
        if !query.filter.admits(EntryType::File, &facts) {
            continue;
        }
        let Ok(kind) = detect(entry.path()) else {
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
        if let Err(e) = searcher.search_path(&query.matcher, entry.path(), &mut sink) {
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
    description = "Search file contents under the configured search roots in-process (ripgrep engine), with size, modification-time and content-detected kind filters. Honors .gitignore, skips binary files, never follows symlinks out of a root, skips /proc, /sys and /dev. Returns typed matches (root, path, line, column, preview, context, kind), capped by maxResults. Network (mount) roots are searched on the member that mounts them, only when opted in, within a per-root time budget; unhealthy mounts are reported unavailable. Dev mode only."
)]
async fn code_search(args: CodeSearchArgs, ctx: &contract::ToolCtx) -> Result<CodeSearchOutput> {
    let query = CodeQuery::from_args(&args)?;
    let cap = result_cap(args.max_results, DEFAULT_MAX_RESULTS)?;
    let policy = NetworkPolicy::new(args.network, args.network_timeout_secs)?;
    let roots = tokio::task::spawn_blocking(SearchRoots::load)
        .await
        .context("load search roots")??;
    let selected: Vec<_> = roots.select(&args.root)?.into_iter().cloned().collect();
    let mut out = CodeSearchOutput::default();
    for root in &selected {
        let remaining = cap.saturating_sub(out.matches.len());
        if remaining == 0 {
            out.truncated = true;
            out.roots.push(RootReport::new(
                &root.name,
                RootStatus::Skipped,
                Some("result cap reached".to_owned()),
            ));
            continue;
        }
        match plan(root, policy, ctx).await {
            RootPlan::Done(report) => out.roots.push(report),
            RootPlan::Local {
                name,
                path,
                deadline,
            } => {
                let job_query = query.clone().with_deadline(deadline);
                let job_name = name.clone();
                let scan = run_local(deadline, move || {
                    search(&job_name, &path, &job_query, remaining)
                })
                .await?;
                match scan {
                    Some(scan) => {
                        out.roots.push(scan.report(&name));
                        out.truncated |= scan.truncated;
                        out.matches.extend(scan.items);
                    }
                    None => out
                        .roots
                        .push(RootReport::new(&name, RootStatus::TimedOut, None)),
                }
            }
            RootPlan::Peer { name, host } => {
                let peer_args = CodeSearchArgs {
                    root: vec![name.clone()],
                    network: true,
                    max_results: u32::try_from(remaining).ok(),
                    ..args.clone()
                };
                match on_peer::<_, CodeSearchOutput>(ctx, &host, TOOL, &peer_args, policy.budget)
                    .await
                {
                    Ok(Some(peer)) => {
                        out.truncated |= peer.truncated;
                        out.matches.extend(peer.matches);
                        out.roots.extend(peer.roots);
                    }
                    Ok(None) => out
                        .roots
                        .push(RootReport::new(&name, RootStatus::TimedOut, None)),
                    Err(e) => out.roots.push(RootReport::new(
                        &name,
                        RootStatus::Unavailable,
                        Some(format!("{e:#}")),
                    )),
                }
            }
        }
    }
    Ok(out)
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
    fn invalid_args_are_refused() {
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
