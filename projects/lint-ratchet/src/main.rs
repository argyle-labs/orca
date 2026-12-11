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

use args::{Action, Args};
use baseline::{Baseline, Verdict};
use error::RatchetError;

fn main() -> ExitCode {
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
    let workspace = scope::Workspace::load(&args.root)?;
    let selection = workspace.select(&args.scope)?;
    eprintln!("lint-ratchet: {}", selection.describe());
    let counts = clippy::count(&args.root, &workspace, &selection)?;
    let baseline = Baseline::read(&args.baseline)?;
    match args.action {
        Action::Update => {
            baseline
                .updated(&counts, &selection)
                .write(&args.baseline)?;
            eprintln!(
                "lint-ratchet: wrote {} ({} violations)",
                args.baseline.display(),
                counts.total()
            );
            Ok(true)
        }
        Action::Check => Ok(report(&baseline.compare(&counts, &selection))),
    }
}

fn report(verdict: &Verdict) -> bool {
    for rise in &verdict.rises {
        eprintln!(
            "error: {} {}: {} violations, baseline allows {}",
            rise.krate, rise.lint, rise.now, rise.allowed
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
