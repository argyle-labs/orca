use std::sync::Arc;

use anyhow::{Result, anyhow};
use contract::BoxFuture;
use contract::config::{APP_LOGS_SUBDIR, APP_STATE_DIR};
use contract::diagnostics::{
    DiagnoseArgs, DiagnosticsProvider, Finding, RepairArgs, RepairOutcome, Severity,
};
use system::config_parse_log::{self, ParseFailure};

pub const PROVIDER_NAME: &str = "config-parse";

const MAX_SCAN_BYTES: u64 = 2 * utils::bytes::MIB;

fn logs_dir_under(home: &std::path::Path) -> std::path::PathBuf {
    home.join(APP_STATE_DIR).join(APP_LOGS_SUBDIR)
}

fn tail_text(path: &std::path::Path, max_bytes: u64) -> Result<String> {
    use std::io::{Read, Seek, SeekFrom};
    let mut f = std::fs::File::open(path)?;
    let len = f.metadata()?.len();
    let start = len.saturating_sub(max_bytes);
    f.seek(SeekFrom::Start(start))?;
    let window = len - start;
    let mut buf = Vec::with_capacity(usize::try_from(window).unwrap_or_default());
    f.take(window).read_to_end(&mut buf)?;
    Ok(String::from_utf8_lossy(&buf).into_owned())
}

fn finding_for(source: &str, f: &ParseFailure) -> Finding {
    let where_ = f
        .path
        .as_deref()
        .map_or_else(|| "an unnamed config file".to_owned(), |p| format!("`{p}`"));
    let fmt = f
        .format
        .map(|x| format!(" ({} parse failure)", x.as_str()))
        .unwrap_or_default();
    Finding {
        id: f.path.as_ref().map_or_else(
            || f.signature.to_owned(),
            |p| format!("{}:{}", f.signature, p),
        ),
        provider: PROVIDER_NAME.to_owned(),
        severity: Severity::Crit,
        title: format!("Config not parseable: {where_}{fmt}"),
        detail: format!(
            "{source} reports a config-parse failure, so the service is running on \
             fallback defaults rather than this file's contents. Logged line:\n{}",
            f.line
        ),
        repair: None,
    }
}

#[derive(Clone, Debug)]
pub struct ConfigParseDiagnostics {
    logs_dir: std::path::PathBuf,
}

impl DiagnosticsProvider for ConfigParseDiagnostics {
    fn name(&self) -> &str {
        PROVIDER_NAME
    }

    fn diagnose(&self, _args: DiagnoseArgs) -> BoxFuture<'_, Result<Vec<Finding>>> {
        Box::pin(async move {
            let dir = &self.logs_dir;
            let Ok(entries) = std::fs::read_dir(dir) else {
                return Ok(Vec::new());
            };
            let mut out = Vec::new();
            for e in entries.flatten() {
                let path = e.path();
                if path.extension().and_then(|x| x.to_str()) != Some("log") {
                    continue;
                }
                let Ok(text) = tail_text(&path, MAX_SCAN_BYTES) else {
                    continue;
                };
                let name = path
                    .file_name()
                    .and_then(|x| x.to_str())
                    .unwrap_or("log")
                    .to_owned();
                for f in config_parse_log::distinct(&config_parse_log::scan(&text)) {
                    out.push(finding_for(&name, &f));
                }
            }
            Ok(out)
        })
    }

    fn repair(&self, args: RepairArgs) -> BoxFuture<'_, Result<RepairOutcome>> {
        Box::pin(async move {
            Err(anyhow!(
                "{PROVIDER_NAME} has no automatic repair for {:?}: a malformed config \
                 must be corrected by hand, then the service reloaded",
                args.repair_id
            ))
        })
    }
}

pub fn register(env: &contract::config::OrcaEnv) {
    contract::diagnostics::register_provider(Arc::new(ConfigParseDiagnostics {
        logs_dir: logs_dir_under(&env.home.clone().unwrap_or_default()),
    }));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_detected_failure_becomes_a_crit_finding_naming_the_file() {
        let f = ParseFailure {
            signature: "dotnet-config-load",
            format: Some(files::config_format::ConfigFormat::Xml),
            path: Some("/etc/jellyfin/network.xml".to_owned()),
            line: "Error loading configuration file: /etc/jellyfin/network.xml".to_owned(),
        };
        let got = finding_for("daemon.log", &f);
        assert_eq!(got.severity, Severity::Crit, "silent fallback is critical");
        assert_eq!(got.provider, PROVIDER_NAME);
        assert!(got.title.contains("/etc/jellyfin/network.xml"));
        assert!(got.title.contains("xml parse failure"));
        assert!(got.detail.contains("Error loading configuration file"));
        assert!(got.repair.is_none(), "orca must not guess config contents");
    }

    #[test]
    fn findings_for_two_files_have_distinct_ids() {
        let mk = |p: &str| ParseFailure {
            signature: "dotnet-config-load",
            format: None,
            path: Some(p.to_owned()),
            line: format!("Error loading configuration file: {p}"),
        };
        let a = finding_for("daemon.log", &mk("/etc/a.xml"));
        let b = finding_for("daemon.log", &mk("/etc/b.xml"));
        assert_ne!(a.id, b.id, "same signature, different file = two findings");
    }

    #[test]
    fn a_pathless_failure_still_yields_a_finding() {
        let f = ParseFailure {
            signature: "dotnet-xml",
            format: None,
            path: None,
            line: "There is an error in XML document (3, 42)".to_owned(),
        };
        let got = finding_for("daemon.log", &f);
        assert_eq!(got.id, "dotnet-xml");
        assert!(got.title.contains("unnamed"));
        assert!(got.detail.contains("(3, 42)"));
    }

    #[test]
    fn tail_text_reads_only_the_window_and_never_splits_into_an_error() {
        let dir = tempfile::tempdir().expect("tempdir");
        let p = dir.path().join("big.log");
        let body = format!("{}émalformed configuration\n", "x".repeat(4096));
        std::fs::write(&p, &body).expect("write");
        let got = tail_text(&p, 64).expect("tail must not fail on a split char");
        assert!(got.len() <= 64 + 4, "window is bounded");
        assert_eq!(config_parse_log::scan(&got).len(), 1);
    }

    #[tokio::test]
    async fn repair_is_an_honest_error_not_a_fake_success() {
        let p = ConfigParseDiagnostics {
            logs_dir: std::path::PathBuf::from("/nonexistent"),
        };
        let r = p
            .repair(RepairArgs {
                provider: PROVIDER_NAME.to_owned(),
                repair_id: "dotnet-config-load:/etc/a.xml".to_owned(),
                confirm: true,
            })
            .await;
        assert!(
            r.is_err(),
            "must not claim to have fixed a config it cannot"
        );
    }

    #[tokio::test]
    async fn register_is_idempotent_and_the_provider_is_reachable() {
        register(&contract::config::OrcaEnv::default());
        register(&contract::config::OrcaEnv::default());
        let n = contract::diagnostics::providers()
            .iter()
            .filter(|p| p.name() == PROVIDER_NAME)
            .count();
        assert_eq!(n, 1, "re-register must replace, not duplicate");
    }
}
