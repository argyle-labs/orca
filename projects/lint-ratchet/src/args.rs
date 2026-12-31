use std::collections::BTreeSet;
use std::path::PathBuf;

use crate::error::RatchetError;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Subcommand {
    Check,
    Update,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CrateReach {
    WithDependents,
    Exact,
}

#[derive(Debug)]
pub(crate) enum ScopeRequest {
    Workspace,
    Since(String),
    Crates(BTreeSet<String>, CrateReach),
}

#[derive(Debug)]
pub(crate) struct Args {
    pub(crate) action: Subcommand,
    pub(crate) root: PathBuf,
    pub(crate) baseline: PathBuf,
    pub(crate) scope: ScopeRequest,
    pub(crate) allow_raise: bool,
    pub(crate) from_json: Option<PathBuf>,
    pub(crate) os: String,
}

impl Args {
    pub(crate) fn parse(mut raw: impl Iterator<Item = String>) -> Result<Self, RatchetError> {
        let action = match raw.next().as_deref() {
            Some("check") => Subcommand::Check,
            Some("update") => Subcommand::Update,
            other => return Err(usage(&format!("unknown action {other:?}"))),
        };
        let mut root = None;
        let mut baseline = None;
        let mut since = None;
        let mut crates = BTreeSet::new();
        let mut allow_raise = false;
        let mut reach = CrateReach::WithDependents;
        let mut from_json = None;
        let mut os = std::env::consts::OS.to_owned();
        while let Some(flag) = raw.next() {
            if flag == "--allow-raise" {
                allow_raise = true;
                continue;
            }
            if flag == "--exact" {
                reach = CrateReach::Exact;
                continue;
            }
            let value = raw
                .next()
                .ok_or_else(|| usage(&format!("{flag} needs a value")))?;
            match flag.as_str() {
                "--root" => root = Some(PathBuf::from(value)),
                "--baseline" => baseline = Some(PathBuf::from(value)),
                "--since" => since = Some(value),
                "--from-json" => from_json = Some(PathBuf::from(value)),
                "--os" => os = value,
                "--crate" => {
                    crates.insert(value);
                }
                _ => return Err(usage(&format!("unknown flag {flag}"))),
            }
        }
        let scope = match (since, crates.is_empty()) {
            (Some(_), false) => return Err(usage("--since and --crate are exclusive")),
            (Some(reference), true) => ScopeRequest::Since(reference),
            (None, false) => ScopeRequest::Crates(crates, reach),
            (None, true) => ScopeRequest::Workspace,
        };
        Ok(Self {
            action,
            root: root.ok_or_else(|| usage("--root is required"))?,
            baseline: baseline.ok_or_else(|| usage("--baseline is required"))?,
            scope,
            allow_raise,
            from_json,
            os,
        })
    }
}

fn usage(problem: &str) -> RatchetError {
    RatchetError::Usage(problem.to_owned())
}
