#![expect(
    clippy::print_stderr,
    reason = "the ratchet reports its verdict on stderr"
)]

mod args;
mod baseline;
mod clippy;
mod error;
mod scope;

use std::process::ExitCode;

use args::{Args, ScopeRequest, Subcommand};
use baseline::{Baseline, BaselineChange, Comparison};
use environment::{EntryPoint, OrcaEnv};
use error::RatchetError;

fn main() -> ExitCode {
    utils::set_build_kind!();
    match run() {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::FAILURE,
        Err(err) => {
            eprintln!("lint-ratchet: {err}");
            ExitCode::from(2)
        }
    }
}

fn run() -> Result<bool, RatchetError> {
    let args = Args::parse(std::env::args().skip(1))?;
    let env = OrcaEnv::load(EntryPoint::Tool)?;
    let workspace = scope::Workspace::load(&args.root, &env)?;
    let selection = workspace.select(&args.scope, &args.baseline)?;
    eprintln!("lint-ratchet: {}", selection.describe());
    let counts = match &args.from_json {
        Some(path) => clippy::count_from_json(path, &workspace, &selection)?,
        None => clippy::count(&args.root, &workspace, &selection)?,
    };
    let baseline = Baseline::read(&args.baseline, &args.os)?;
    match args.action {
        Subcommand::Update => {
            let (updated, rises) = baseline.updated(&counts, &selection, args.allow_raise);
            report_rises(&rises);
            let Some(updated) = updated else {
                eprintln!("lint-ratchet: refusing to raise the baseline without --allow-raise");
                return Ok(false);
            };
            updated.write(&args.baseline)?;
            eprintln!(
                "lint-ratchet: wrote {} ({} violations)",
                args.baseline.display(),
                counts.total()
            );
            Ok(true)
        }
        Subcommand::Check => {
            let raised = match &args.scope {
                ScopeRequest::Since(reference) => {
                    let earlier =
                        scope::baseline_at(&args.root, reference, &args.baseline, &args.os)?;
                    earlier.map_or_else(
                        || {
                            eprintln!(
                                "lint-ratchet: {reference} has no {} baseline to compare against",
                                args.os
                            );
                            Vec::new()
                        },
                        |earlier| baseline::rises(&earlier, &baseline.lint_counts()),
                    )
                }
                ScopeRequest::Workspace | ScopeRequest::Crates(..) => Vec::new(),
            };
            for rise in &raised {
                eprintln!(
                    "error: {} {}: baseline raised to {} from {} since the reference",
                    rise.krate, rise.lint, rise.now, rise.allowed
                );
            }
            Ok(report(&baseline.compare(&counts, &selection)) && raised.is_empty())
        }
    }
}

fn report_rises(rises: &[BaselineChange]) {
    for rise in rises {
        eprintln!(
            "error: {} {}: {} violations, baseline allows {}",
            rise.krate, rise.lint, rise.now, rise.allowed
        );
    }
}

fn report(verdict: &Comparison) -> bool {
    report_rises(&verdict.rises);
    for site in &verdict.new_sites {
        eprintln!(
            "error: {} {}: new violation at {}",
            site.krate, site.lint, site.fingerprint
        );
    }
    for drop in &verdict.drops {
        eprintln!(
            "error: {} {}: down to {} from {}; lower the baseline with `lint-ratchet update`",
            drop.krate, drop.lint, drop.now, drop.allowed
        );
    }
    if verdict.passes() {
        eprintln!("lint-ratchet: no count above or below the baseline");
    }
    verdict.passes()
}
