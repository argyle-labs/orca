use std::collections::HashSet;
use std::time::Duration;

use anyhow::{Result, bail};
use contract::security::{
    ScanReport, ScanRequest, ScannedFinding, Severity, resolve_scanners, scanners,
};
use notifications::dismissable::{self as alerts, AUDIT_SOURCE, RaiseInput, State};
use utils::id::Id;

const RESOLVED_RETENTION: Duration = Duration::from_hours(30 * 24);

#[orca::object]
pub struct ScannerOutcome {
    pub scanner: String,
    #[orca(optional)]
    pub error: Option<String>,
    pub raised: usize,
    pub resolved: usize,
}

#[must_use]
pub fn alert_source(scanner: &str) -> String {
    format!("{AUDIT_SOURCE}security.{scanner}")
}

fn subject(unit_id: &Id, f: &ScannedFinding) -> String {
    format!(
        "{unit_id}/{}",
        f.package
            .as_deref()
            .or(f.file.as_deref())
            .unwrap_or_default()
    )
}

const fn alert_severity(s: Severity) -> alerts::Severity {
    match s {
        Severity::Unknown | Severity::Low => alerts::Severity::Info,
        Severity::Medium => alerts::Severity::Warn,
        Severity::High => alerts::Severity::Error,
        Severity::Critical => alerts::Severity::Critical,
    }
}

pub fn record(unit_id: &Id, scanner: &str, report: &ScanReport) -> Result<ScannerOutcome> {
    let source = alert_source(scanner);
    let mut seen = HashSet::new();
    for f in &report.findings {
        let subject = subject(unit_id, f);
        let key = alerts::finding_key(&format!("security.{scanner}"), &f.id, &subject);
        alerts::raise(&RaiseInput {
            key: key.clone(),
            source: source.clone(),
            kind: f.id.clone(),
            subject,
            source_ref: None,
            severity: alert_severity(f.severity),
            actionable: f.fixed_version.is_some(),
            fix: None,
            title: f.title.clone().unwrap_or_else(|| f.id.clone()),
            body: Some(format!(
                "{} on unit {unit_id}{}",
                f.id,
                f.fixed_version
                    .as_deref()
                    .map_or_else(String::new, |v| format!("; fixed in {v}"))
            )),
            user_id: None,
        })?;
        seen.insert(key);
    }
    let coverage: Option<HashSet<&str>> = report
        .coverage
        .as_ref()
        .map(|c| c.iter().map(String::as_str).collect());
    let unit_prefix = format!("{unit_id}/");
    let mut resolved = 0;
    let cutoff = utils::time::now().minus(RESOLVED_RETENTION);
    for alert in alerts::list(&alerts::AlertFilter::default())?
        .into_iter()
        .filter(|a| a.source == source)
    {
        let Some(target) = alert.subject.strip_prefix(&unit_prefix) else {
            continue;
        };
        if alert.state == State::Resolved && alert.updated_at < cutoff {
            alerts::delete(&alert.key)?;
            continue;
        }
        let scoped = coverage
            .as_ref()
            .map_or(report.complete, |c| c.contains(target));
        if scoped && alert.state == State::Active && !seen.contains(&alert.key) {
            alerts::resolve(&alert.key)?;
            resolved += 1;
        }
    }
    Ok(ScannerOutcome {
        scanner: scanner.to_owned(),
        error: None,
        raised: seen.len(),
        resolved,
    })
}

pub async fn scan(unit_id: &Id, scanner: Option<&str>) -> Result<Vec<ScannerOutcome>> {
    let registered = scanners();
    let selected: Vec<_> = match scanner {
        Some(query) => {
            let names: Vec<String> = resolve_scanners(registered.iter().map(|s| s.name()), query)?
                .into_iter()
                .map(str::to_owned)
                .collect();
            registered
                .into_iter()
                .filter(|s| names.iter().any(|n| n == s.name()))
                .collect()
        }
        None => registered,
    };
    if selected.is_empty() {
        match scanner {
            Some(n) => bail!("no security scanner named '{n}'"),
            None => bail!("no security scanners registered"),
        }
    }
    let mut outcomes = Vec::with_capacity(selected.len());
    for s in selected {
        let name = s.name().to_owned();
        let result = match s
            .scan(ScanRequest {
                unit_id: unit_id.clone(),
            })
            .await
        {
            Ok(report) => {
                let (unit_id, name) = (unit_id.clone(), name.clone());
                tokio::task::spawn_blocking(move || record(&unit_id, &name, &report))
                    .await
                    .unwrap_or_else(|e| Err(anyhow::anyhow!("record task failed: {e}")))
            }
            Err(e) => Err(e),
        };
        outcomes.push(result.unwrap_or_else(|e| ScannerOutcome {
            scanner: name,
            error: Some(format!("{e:#}")),
            raised: 0,
            resolved: 0,
        }));
    }
    Ok(outcomes)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unit() -> Id {
        "00000000-0000-7000-8000-000000000001".parse().unwrap()
    }

    fn finding(id: &str, pkg: &str) -> ScannedFinding {
        ScannedFinding {
            id: id.into(),
            severity: Severity::High,
            title: None,
            package: Some(pkg.into()),
            file: None,
            installed_version: Some("1.0".into()),
            fixed_version: None,
        }
    }

    fn report(
        findings: Vec<ScannedFinding>,
        complete: bool,
        coverage: Option<&[&str]>,
    ) -> ScanReport {
        ScanReport {
            findings,
            complete,
            coverage: coverage.map(|c| c.iter().map(|s| (*s).to_owned()).collect()),
        }
    }

    fn states() -> Vec<(String, State)> {
        let mut rows: Vec<_> = alerts::list(&alerts::AlertFilter::default())
            .unwrap()
            .into_iter()
            .map(|a| (a.kind, a.state))
            .collect();
        rows.sort_by(|a, b| a.0.cmp(&b.0));
        rows
    }

    #[test]
    fn scans_raise_resolve_and_reopen_findings_in_place() {
        let dir = tempfile::tempdir().unwrap();
        db::with_thread_db_path(&dir.path().join("orca.db"), || {
            db::pool::Db::process().write(|_| Ok(())).unwrap();
            let u = unit();
            record(
                &u,
                "s",
                &report(vec![finding("A", "a"), finding("B", "b")], false, None),
            )
            .unwrap();
            let first_seen = || {
                alerts::list(&alerts::AlertFilter::default())
                    .unwrap()
                    .into_iter()
                    .find(|a| a.kind == "A")
                    .unwrap()
                    .created_at
            };
            let first = first_seen();

            let partial = record(&u, "s", &report(vec![], false, None)).unwrap();
            assert_eq!(partial.resolved, 0, "an incomplete report only adds");

            let scoped = record(&u, "s", &report(vec![], false, Some(&["a"]))).unwrap();
            assert_eq!(scoped.resolved, 1, "coverage limits what resolves");
            assert_eq!(
                states(),
                [("A".into(), State::Resolved), ("B".into(), State::Active)]
            );

            record(&u, "s", &report(vec![finding("A", "a")], true, None)).unwrap();
            assert_eq!(
                states(),
                [("A".into(), State::Active), ("B".into(), State::Resolved)]
            );
            assert_eq!(first_seen(), first, "reopen keeps first-seen");
        });
    }
}
