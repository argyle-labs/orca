use anyhow::{Context, Result, ensure};
use derive_tool::orca_tool;
use grep_matcher::Matcher;
use grep_regex::{RegexMatcher, RegexMatcherBuilder};
use grep_searcher::{
    BinaryDetection, Searcher, SearcherBuilder, Sink, SinkContext, SinkContextKind, SinkMatch,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::code_roots::{CodeRoot, CodeRoots, relative_display, result_cap, walk_files};

const DEFAULT_MAX_RESULTS: u32 = 200;
const MAX_CONTEXT_LINES: u8 = 10;
const PREVIEW_CHARS: usize = 400;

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
#[derive(Debug)]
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
    #[arg(long)]
    #[orca(description = "Lines of context before and after each match (0-10, default 0).")]
    pub context: Option<u8>,
    #[arg(long)]
    #[orca(description = "Maximum matches to return (1-2000, default 200).")]
    pub max_results: Option<u32>,
    #[arg(long)]
    #[orca(description = "Code roots to search, by name. Default: every configured root.")]
    pub root: Vec<String>,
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
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct CodeSearchOutput {
    pub matches: Vec<CodeMatch>,
    #[schemars(description = "True when the result cap stopped the search early.")]
    pub truncated: bool,
}

#[derive(Debug)]
pub struct CodeQuery {
    matcher: RegexMatcher,
    include: Vec<String>,
    exclude: Vec<String>,
    context: usize,
    cap: usize,
}

impl CodeQuery {
    pub fn from_args(args: &CodeSearchArgs) -> Result<Self> {
        ensure!(!args.pattern.is_empty(), "pattern must not be empty");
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
            include: args.include.clone(),
            exclude: args.exclude.clone(),
            context: usize::from(context),
            cap: result_cap(args.max_results, DEFAULT_MAX_RESULTS)?,
        })
    }
}

pub fn search(roots: &[&CodeRoot], query: &CodeQuery) -> Result<CodeSearchOutput> {
    let mut searcher = SearcherBuilder::new()
        .line_number(true)
        .before_context(query.context)
        .after_context(query.context)
        .binary_detection(BinaryDetection::quit(b'\x00'))
        .build();
    let mut matches = Vec::new();
    for root in roots {
        for entry in walk_files(&root.path, &query.include, &query.exclude)? {
            if matches.len() >= query.cap {
                return Ok(CodeSearchOutput {
                    matches,
                    truncated: true,
                });
            }
            let mut sink = MatchSink {
                matcher: &query.matcher,
                root,
                path: relative_display(&root.path, entry.path()),
                pending_before: Vec::new(),
                matches: &mut matches,
                cap: query.cap,
            };
            if let Err(e) = searcher.search_path(&query.matcher, entry.path(), &mut sink) {
                tracing::debug!(path = %entry.path().display(), "code.search skipped file: {e}");
            }
        }
    }
    let truncated = matches.len() >= query.cap;
    Ok(CodeSearchOutput { matches, truncated })
}

struct MatchSink<'a> {
    matcher: &'a RegexMatcher,
    root: &'a CodeRoot,
    path: String,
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
            root: self.root.name.clone(),
            path: self.path.clone(),
            line: mat.line_number().unwrap_or(0),
            column,
            preview: preview(bytes),
            before: std::mem::take(&mut self.pending_before),
            after: Vec::new(),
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
    role = "admin",
    dev_only = true,
    local_only = true,
    description = "Search the configured code roots in-process (ripgrep engine). Honors .gitignore, skips binary files, and returns typed matches (root, path, line, column, preview, context), capped by maxResults. Dev mode only."
)]
async fn code_search(args: CodeSearchArgs, _ctx: &contract::ToolCtx) -> Result<CodeSearchOutput> {
    let query = CodeQuery::from_args(&args)?;
    tokio::task::spawn_blocking(move || {
        let roots = CodeRoots::load()?;
        let selected = roots.select(&args.root)?;
        search(&selected, &query)
    })
    .await
    .context("code.search worker failed")?
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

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
        Ok(dir)
    }

    fn args(pattern: &str) -> CodeSearchArgs {
        CodeSearchArgs {
            pattern: pattern.to_owned(),
            ..CodeSearchArgs::default()
        }
    }

    fn run(dir: &Path, args: &CodeSearchArgs) -> Result<CodeSearchOutput> {
        let root = CodeRoot {
            name: "fx".to_owned(),
            path: dir.to_path_buf(),
        };
        search(&[&root], &CodeQuery::from_args(args)?)
    }

    #[test]
    fn smart_case_literal_search_respects_gitignore() -> Result<()> {
        let dir = fixture()?;
        let out = run(dir.path(), &args("alpha"))?;
        let paths: Vec<(&str, u64, u64)> = out
            .matches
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
        assert!(!out.truncated);
        Ok(())
    }

    #[test]
    fn literal_mode_does_not_interpret_regex_syntax() -> Result<()> {
        let dir = fixture()?;
        assert_eq!(run(dir.path(), &args("a.b"))?.matches.len(), 1);
        let regex = CodeSearchArgs {
            mode: PatternMode::Regex,
            ..args("fn [ab]")
        };
        assert_eq!(run(dir.path(), &regex)?.matches.len(), 3);
        Ok(())
    }

    #[test]
    fn case_sensitive_and_globs_narrow_the_search() -> Result<()> {
        let dir = fixture()?;
        let sensitive = CodeSearchArgs {
            case: CaseMode::Sensitive,
            include: vec!["*.rs".into()],
            ..args("alpha")
        };
        assert_eq!(run(dir.path(), &sensitive)?.matches.len(), 1);
        let excluded = CodeSearchArgs {
            exclude: vec!["*.md".into()],
            ..args("alpha")
        };
        assert!(
            run(dir.path(), &excluded)?
                .matches
                .iter()
                .all(|m| m.path != "notes.md")
        );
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
        let m = out.matches.first().context("one match")?;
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
        assert_eq!(out.matches.len(), 1);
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
