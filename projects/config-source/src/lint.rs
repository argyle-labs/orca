use derive_tool::orca_tool;
use fleet_config::LintReport;

#[derive::orca_struct(args, verbatim, no_default)]
pub struct ConfigLintArgs {
    #[orca(description = "Root of the fleet config tree to lint.")]
    pub path: String,
}

#[orca_tool(
    id = "019d6a41-7c3e-7b52-9a1f-5e2d8c4b7a10",
    domain = "config",
    verb = "lint",
    role = "admin",
    local_only = true,
    cli = manual,
    description = "Load a fleet config tree and report every structural problem at once: unclaimed files, TOML syntax, unknown keys, closed-set values, malformed routes and secret refs, and plain strings that look like secrets. Each problem names its file, line and column. Reads only the tree; changes nothing."
)]
fn config_lint(
    ConfigLintArgs { path }: ConfigLintArgs,
    _ctx: &contract::ToolCtx,
) -> anyhow::Result<LintReport> {
    let root = std::fs::canonicalize(&path).map_err(|e| anyhow::anyhow!("{path}: {e}"))?;
    Ok(fleet_config::load(&root).report)
}

const JSON_FLAG: &str = "json";

fn render(report: &LintReport, json: bool) -> anyhow::Result<()> {
    use std::io::Write as _;
    let mut out = std::io::stdout().lock();
    if json {
        writeln!(out, "{}", serde_json::to_string_pretty(report)?)?;
    } else {
        for problem in &report.problems {
            writeln!(out, "{problem}")?;
        }
    }
    anyhow::ensure!(
        report.is_clean(),
        "{} error(s) in {}",
        report.errors(),
        report.root
    );
    Ok(())
}

const _: () = {
    use ::contract::{OrcaTool, OrcaToolDef};
    use macro_runtime::tool_registry::cli::{CliOp, CliRunFuture};

    fn build() -> ::clap::Command {
        let cmd = ::clap::Command::new("lint")
            .about(<ConfigLint as OrcaToolDef>::DESCRIPTION)
            .arg(
                ::clap::Arg::new(JSON_FLAG)
                    .long(JSON_FLAG)
                    .action(::clap::ArgAction::SetTrue)
                    .help("Print the report as JSON."),
            );
        <<ConfigLint as OrcaToolDef>::Args as ::clap::Args>::augment_args(cmd)
    }

    fn run(
        m: &::clap::ArgMatches,
        ctx: ::std::sync::Arc<::contract::ToolCtx>,
        _dispatcher: &'static macro_runtime::tool_registry::ToolDispatcher,
    ) -> CliRunFuture {
        let m = m.clone();
        Box::pin(async move {
            let args = macro_runtime::tool_registry::cli::parse_op_args::<ConfigLint>(&m)?;
            let report = <ConfigLint as OrcaTool>::run(args, &ctx).await?;
            render(&report, m.get_flag(JSON_FLAG))
        })
    }

    ::inventory::submit! {
        CliOp {
            domain: "config",
            verb: "lint",
            summary: <ConfigLint as OrcaToolDef>::DESCRIPTION,
            build,
            run,
        }
    }
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lint_reports_a_missing_tree_as_a_problem() {
        let report = fleet_config::load(std::path::Path::new("/nonexistent/fleet"));
        assert!(!report.report.is_clean());
        assert!(render(&report.report, true).is_err());
    }

    #[test]
    fn text_render_fails_on_problems_and_passes_a_clean_tree() {
        let missing = fleet_config::load(std::path::Path::new("/nonexistent/fleet"));
        assert!(render(&missing.report, false).is_err());
        let clean = LintReport {
            root: "fleet".to_owned(),
            files: 0,
            problems: Vec::new(),
        };
        assert!(render(&clean, false).is_ok());
    }
}
