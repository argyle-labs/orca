use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::io::{BufRead, BufReader};
use std::path::Path;
use std::process::Stdio;

use serde::Deserialize;

use crate::baseline::Tally;
use crate::error::RatchetError;
use crate::scope::{self, CrateSelection, Workspace};

const FEATURE_SETS: &[&[&str]] = &[&[], &["--all-features"]];

const HAKARI_PACKAGE: &str = "orca-workspace-hack";
const HAKARI_UNIFIED_LINT: &str = "clippy::multiple_crate_versions";

#[derive::orca_struct(deserialize_only, no_schema, verbatim, no_clone)]
struct CargoMessage {
    reason: String,
    package_id: Option<String>,
    message: Option<Diagnostic>,
    success: Option<bool>,
}

#[derive::orca_struct(deserialize_only, no_schema, verbatim, no_clone)]
struct Diagnostic {
    level: String,
    message: String,
    code: Option<Code>,
    spans: Vec<Span>,
    rendered: Option<String>,
}

#[derive::orca_struct(deserialize_only, no_schema, verbatim, no_clone)]
struct Code {
    code: String,
}

#[derive::orca_struct(deserialize_only, no_schema, verbatim, no_clone)]
struct Span {
    file_name: String,
    line_start: u64,
    column_start: u64,
    is_primary: bool,
    #[serde(default)]
    text: Vec<SpanLine>,
    expansion: Option<Box<Expansion>>,
}

#[derive::orca_struct(deserialize_only, no_schema, verbatim, no_clone)]
struct Expansion {
    span: Span,
}

#[derive::orca_struct(deserialize_only, no_schema, verbatim, no_clone)]
struct SpanLine {
    text: String,
    highlight_start: usize,
    highlight_end: usize,
}

#[derive(Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Site {
    krate: String,
    lint: String,
    file: String,
    line: u64,
    column: u64,
    message: String,
    fingerprint: String,
}

struct ClippyTarget<'a> {
    root: &'a Path,
    packages: Vec<&'a str>,
    workspace: &'a Workspace,
    selection: &'a CrateSelection,
}

#[derive(Debug, Default)]
struct Run {
    sites: BTreeSet<Site>,
    errors: Vec<String>,
}

#[derive(Debug, Default)]
pub(crate) struct Counts(pub Tally);

impl Counts {
    pub(crate) fn total(&self) -> u64 {
        self.0
            .values()
            .flat_map(BTreeMap::values)
            .flat_map(BTreeMap::values)
            .sum()
    }

    fn from_sites(sites: BTreeSet<Site>) -> Self {
        let mut counts = Self::default();
        for site in sites {
            *counts
                .0
                .entry(site.krate)
                .or_default()
                .entry(site.lint)
                .or_default()
                .entry(site.fingerprint)
                .or_default() += 1;
        }
        counts
    }
}

pub(crate) fn count(
    root: &Path,
    workspace: &Workspace,
    selection: &CrateSelection,
) -> Result<Counts, RatchetError> {
    let packages = match selection {
        CrateSelection::Crates(crates) if crates.is_empty() => return Ok(Counts::default()),
        CrateSelection::Crates(crates) => crates.iter().flat_map(|c| ["-p", c.as_str()]).collect(),
        CrateSelection::Workspace(_) => vec!["--workspace"],
    };
    let target = ClippyTarget {
        root,
        packages,
        workspace,
        selection,
    };
    let mut run = Run::default();
    for features in FEATURE_SETS {
        clippy(&target, features, &mut run)?;
    }
    if !run.errors.is_empty() {
        return Err(RatchetError::Compile(run.errors.join("\n")));
    }
    Ok(Counts::from_sites(run.sites))
}

pub(crate) fn count_from_json(
    path: &Path,
    workspace: &Workspace,
    selection: &CrateSelection,
) -> Result<Counts, RatchetError> {
    let read_error = |source| RatchetError::Read {
        path: path.to_owned(),
        source,
    };
    let file = File::open(path).map_err(read_error)?;
    let mut run = Run::default();
    for line in BufReader::new(file).lines() {
        collect(&line.map_err(read_error)?, workspace, selection, &mut run);
    }
    if !run.errors.is_empty() {
        return Err(RatchetError::Compile(run.errors.join("\n")));
    }
    Ok(Counts::from_sites(run.sites))
}

fn clippy(target: &ClippyTarget<'_>, features: &[&str], run: &mut Run) -> Result<(), RatchetError> {
    let shown = format!("cargo clippy {}", features.join(" "));
    let mut child = scope::command("cargo")
        .args([
            "clippy",
            "--locked",
            "--all-targets",
            "--message-format=json",
        ])
        .args(features)
        .args(&target.packages)
        .current_dir(target.root)
        .stdout(Stdio::piped())
        .spawn()
        .map_err(|source| RatchetError::Spawn {
            command: shown.clone(),
            source,
        })?;
    if let Some(stdout) = child.stdout.take() {
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            collect(&line, target.workspace, target.selection, run);
        }
    }
    let status = child.wait().map_err(|source| RatchetError::Spawn {
        command: shown.clone(),
        source,
    })?;
    finish(&shown, status.success(), run)
}

fn finish(shown: &str, success: bool, run: &Run) -> Result<(), RatchetError> {
    if success || !run.errors.is_empty() {
        return Ok(());
    }
    Err(RatchetError::Clippy(shown.to_owned()))
}

fn collect(line: &str, workspace: &Workspace, selection: &CrateSelection, run: &mut Run) {
    let Ok(message) = serde_json::from_str::<CargoMessage>(line) else {
        return;
    };
    if message.reason == "build-finished" && message.success == Some(false) {
        run.errors
            .push("cargo reported the build as failed".to_owned());
        return;
    }
    if message.reason != "compiler-message" {
        return;
    }
    let Some(diagnostic) = message.message else {
        return;
    };
    if diagnostic.level.starts_with("error") {
        run.errors.push(
            diagnostic
                .rendered
                .unwrap_or_else(|| diagnostic.message.clone()),
        );
        return;
    }
    let primary = diagnostic.spans.iter().find(|s| s.is_primary);
    let Some(krate) = message
        .package_id
        .as_deref()
        .and_then(|id| workspace.crate_name(id))
        .map(|emitter| {
            primary
                .is_none()
                .then(|| named_package(&diagnostic.message, workspace))
                .flatten()
                .unwrap_or(emitter)
        })
    else {
        return;
    };
    if !selection.includes(krate) || diagnostic.level != "warning" {
        return;
    }
    let Some(code) = &diagnostic.code else {
        return;
    };
    if krate == HAKARI_PACKAGE && code.code == HAKARI_UNIFIED_LINT {
        return;
    }
    let primary = primary.map(|span| local_span(span, workspace));
    let file = primary
        .map(|s| workspace.relative(&s.file_name))
        .unwrap_or_default();
    let text = primary
        .map(highlighted)
        .filter(|t| !t.trim().is_empty())
        .unwrap_or_else(|| diagnostic.message.clone());
    run.sites.insert(Site {
        krate: krate.to_owned(),
        fingerprint: fingerprint(&file, &text),
        lint: code.code.clone(),
        file,
        line: primary.map_or(0, |s| s.line_start),
        column: primary.map_or(0, |s| s.column_start),
        message: diagnostic.message.clone(),
    });
}

fn local_span<'a>(mut span: &'a Span, workspace: &Workspace) -> &'a Span {
    while !workspace.contains(&span.file_name)
        && let Some(expansion) = &span.expansion
    {
        span = &expansion.span;
    }
    span
}

fn named_package<'a>(message: &str, workspace: &'a Workspace) -> Option<&'a str> {
    let name = message.strip_prefix("package `")?.split('`').next()?;
    workspace.member(name)
}

fn highlighted(span: &Span) -> String {
    span.text
        .iter()
        .map(|line| {
            line.text
                .chars()
                .take(line.highlight_end.saturating_sub(1))
                .skip(line.highlight_start.saturating_sub(1))
                .collect::<String>()
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn fingerprint(file: &str, text: &str) -> String {
    let normalized = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let hash = normalized
        .bytes()
        .fold(0xcbf2_9ce4_8422_2325_u64, |hash, byte| {
            (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
        });
    format!("{file}#{hash:016x}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scope::Workspace;

    fn workspace() -> Workspace {
        Workspace::fixture(&[("app 0.1.0 (path+file:///ws/app)", "app", "/ws/app", &[])])
    }

    fn warning(line: u64, snippet: &str) -> String {
        serde_json::json!({
            "reason": "compiler-message",
            "package_id": "app 0.1.0 (path+file:///ws/app)",
            "message": {
                "level": "warning",
                "message": "used `unwrap()`",
                "code": {"code": "clippy::unwrap_used"},
                "rendered": null,
                "spans": [{
                    "file_name": "app/src/lib.rs",
                    "line_start": line,
                    "column_start": 5,
                    "is_primary": true,
                    "text": [{"text": format!("    {snippet};"), "highlight_start": 5, "highlight_end": 5 + snippet.len()}]
                }]
            }
        })
        .to_string()
    }

    fn collect_all(lines: &[String]) -> Run {
        let mut run = Run::default();
        let selection = CrateSelection::Workspace("test".to_owned());
        for line in lines {
            collect(line, &workspace(), &selection, &mut run);
        }
        run
    }

    #[test]
    fn saved_json_counts_match_the_streamed_run() {
        let lines = [
            warning(3, "x.unwrap()"),
            warning(3, "x.unwrap()"),
            warning(9, "x.unwrap()"),
            warning(4, "y.unwrap()"),
        ];
        let path = std::env::temp_dir().join(format!("lint-ratchet-{}.json", std::process::id()));
        std::fs::write(&path, lines.join("\n")).expect("write fixture");
        let selection = CrateSelection::Workspace("test".to_owned());
        let saved = count_from_json(&path, &workspace(), &selection).expect("count saved json");
        std::fs::remove_file(&path).expect("remove fixture");
        let streamed = Counts::from_sites(collect_all(&lines).sites);
        assert_eq!(saved.0, streamed.0);
        assert_eq!(saved.total(), 3);
    }

    #[test]
    fn saved_json_with_a_compile_error_fails() {
        let path =
            std::env::temp_dir().join(format!("lint-ratchet-err-{}.json", std::process::id()));
        std::fs::write(&path, r#"{"reason":"build-finished","success":false}"#)
            .expect("write fixture");
        let selection = CrateSelection::Workspace("test".to_owned());
        let result = count_from_json(&path, &workspace(), &selection);
        std::fs::remove_file(&path).expect("remove fixture");
        assert!(matches!(result, Err(RatchetError::Compile(_))));
    }

    #[test]
    fn non_zero_clippy_exit_fails_even_without_diagnostics() {
        assert!(matches!(
            finish("cargo clippy", false, &Run::default()),
            Err(RatchetError::Clippy(_))
        ));
    }

    #[test]
    fn failed_build_finished_message_is_an_error() {
        let line = r#"{"reason":"build-finished","success":false}"#.to_owned();
        assert_eq!(collect_all(&[line]).errors.len(), 1);
    }

    #[test]
    fn build_script_failure_in_unselected_crate_is_an_error() {
        let line = serde_json::json!({
            "reason": "compiler-message",
            "package_id": "other 0.1.0 (path+file:///ws/other)",
            "message": {"level": "error", "message": "failed to run custom build command", "code": null, "spans": [], "rendered": "error: build"}
        })
        .to_string();
        let mut run = Run::default();
        let selection = CrateSelection::Crates(BTreeSet::from(["app".to_owned()]));
        collect(&line, &workspace(), &selection, &mut run);
        assert_eq!(run.errors, ["error: build"]);
    }

    #[test]
    fn internal_compiler_error_level_is_an_error() {
        let line = serde_json::json!({
            "reason": "compiler-message",
            "package_id": "app 0.1.0 (path+file:///ws/app)",
            "message": {"level": "error: internal compiler error", "message": "panicked", "code": null, "spans": [], "rendered": null}
        })
        .to_string();
        assert_eq!(collect_all(&[line]).errors, ["panicked"]);
    }

    #[test]
    fn workspace_level_lint_counts_against_the_package_it_names() {
        let ws = Workspace::fixture(&[("a-id", "a", "/ws/a", &[]), ("b-id", "b", "/ws/b", &[])]);
        let about_b = |emitter: &str| {
            serde_json::json!({
                "reason": "compiler-message",
                "package_id": emitter,
                "message": {"level": "warning", "message": "package `b` is missing `package.readme` metadata", "code": {"code": "clippy::cargo_common_metadata"}, "spans": [], "rendered": null}
            })
            .to_string()
        };
        let tally = |selection: CrateSelection| {
            let mut run = Run::default();
            for emitter in ["a-id", "b-id"] {
                collect(&about_b(emitter), &ws, &selection, &mut run);
            }
            Counts::from_sites(run.sites).0
        };
        let whole = tally(CrateSelection::Workspace("test".to_owned()));
        let subset = tally(CrateSelection::Crates(BTreeSet::from(["b".to_owned()])));
        assert_eq!(whole, subset);
        assert_eq!(Counts(whole).total(), 1);
    }

    #[test]
    fn absolute_span_paths_are_stored_relative_to_the_root() {
        let line = serde_json::json!({
            "reason": "compiler-message",
            "package_id": "app 0.1.0 (path+file:///ws/app)",
            "message": {"level": "warning", "message": "multiple versions for dependency `x`", "code": {"code": "clippy::multiple_crate_versions"}, "rendered": null,
                "spans": [{"file_name": "/ws/clippy.toml", "line_start": 1, "column_start": 1, "is_primary": true, "text": []}]}
        })
        .to_string();
        let site = collect_all(&[line])
            .sites
            .into_iter()
            .next()
            .map(|s| s.fingerprint);
        assert_eq!(
            site,
            Some(fingerprint(
                "clippy.toml",
                "multiple versions for dependency `x`"
            ))
        );
    }

    #[test]
    fn spans_inside_toolchain_macros_resolve_to_the_workspace_call_site() {
        let line = serde_json::json!({
            "reason": "compiler-message",
            "package_id": "app 0.1.0 (path+file:///ws/app)",
            "message": {"level": "warning", "message": "panic", "code": {"code": "clippy::panic"}, "rendered": null,
                "spans": [{"file_name": "/toolchain/core/src/macros/mod.rs", "line_start": 9, "column_start": 1, "is_primary": true, "text": [],
                    "expansion": {"span": {"file_name": "app/src/lib.rs", "line_start": 4, "column_start": 5, "is_primary": false,
                        "text": [{"text": "    assert!(ok);", "highlight_start": 5, "highlight_end": 16}]}}}]}
        })
        .to_string();
        let site = collect_all(&[line])
            .sites
            .into_iter()
            .next()
            .map(|s| s.fingerprint);
        assert_eq!(site, Some(fingerprint("app/src/lib.rs", "assert!(ok)")));
    }

    #[test]
    fn workspace_hack_is_exempt_only_from_multiple_crate_versions() {
        let ws = Workspace::fixture(&[("hack-id", HAKARI_PACKAGE, "/ws/hack", &[])]);
        let about = |lint: &str| {
            serde_json::json!({
                "reason": "compiler-message",
                "package_id": "hack-id",
                "message": {"level": "warning", "message": "multiple versions for dependency `x`", "code": {"code": lint}, "spans": [], "rendered": null}
            })
            .to_string()
        };
        let mut run = Run::default();
        let selection = CrateSelection::Workspace("test".to_owned());
        for lint in [HAKARI_UNIFIED_LINT, "clippy::cargo_common_metadata"] {
            collect(&about(lint), &ws, &selection, &mut run);
        }
        let lints: Vec<_> = run.sites.into_iter().map(|s| s.lint).collect();
        assert_eq!(lints, ["clippy::cargo_common_metadata"]);
    }

    #[test]
    fn same_site_from_two_feature_runs_counts_once() {
        let run = collect_all(&[warning(3, "x.unwrap()"), warning(3, "x.unwrap()")]);
        assert_eq!(Counts::from_sites(run.sites).total(), 1);
    }

    #[test]
    fn fingerprint_ignores_line_and_whitespace_but_not_text() {
        assert_eq!(
            fingerprint("a.rs", "x.unwrap( )"),
            fingerprint("a.rs", "x.unwrap(  )")
        );
        assert_ne!(
            fingerprint("a.rs", "x.unwrap()"),
            fingerprint("a.rs", "y.unwrap()")
        );
        let moved = collect_all(&[warning(3, "x.unwrap()"), warning(9, "x.unwrap()")]);
        let counts = Counts::from_sites(moved.sites);
        let sites = &counts.0["app"]["clippy::unwrap_used"];
        assert_eq!(sites.len(), 1);
        assert_eq!(sites.values().sum::<u64>(), 2);
    }

    #[test]
    fn highlighted_takes_only_the_span() {
        let run = collect_all(&[warning(3, "x.unwrap()")]);
        let site = run.sites.into_iter().next().map(|s| s.fingerprint);
        assert_eq!(site, Some(fingerprint("app/src/lib.rs", "x.unwrap()")));
    }
}
