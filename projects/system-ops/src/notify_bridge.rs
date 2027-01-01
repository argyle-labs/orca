use anyhow::Result;
use contract::diagnostics::{self, Finding, Severity as DiagSeverity};
use notifications::dismissable::{
    self as store, Fix, RaiseInput, Severity as NotifySeverity, State,
};
use std::collections::HashSet;

use store::AUDIT_SOURCE as SOURCE_PREFIX;

const fn map_severity(s: DiagSeverity) -> Option<NotifySeverity> {
    match s {
        DiagSeverity::Ok | DiagSeverity::Info => None,
        DiagSeverity::Warn => Some(NotifySeverity::Warn),
        DiagSeverity::Crit => Some(NotifySeverity::Critical),
    }
}

fn raise_input_for(f: &Finding) -> Option<RaiseInput> {
    let severity = map_severity(f.severity)?;
    Some(RaiseInput {
        key: store::finding_key(&f.source, &f.kind.0, &f.subject),
        source: format!("{SOURCE_PREFIX}{}", f.source),
        kind: f.kind.0.clone(),
        subject: f.subject.clone(),
        source_ref: Some(f.subject.clone()),
        severity,
        actionable: !f.remediation.is_empty(),
        fix: f.remediation.first().cloned().map(|r| Fix {
            url: None,
            remediation: Some(r),
        }),
        title: f.cause.clone(),
        body: (!f.detail.is_empty()).then(|| f.detail.clone()),
        user_id: None,
    })
}

#[orca::object(
    eq,
    default,
    no_clone,
    description = "Outcome of a bridge reconcile pass."
)]
pub struct BridgeReport {
    #[orca(description = "Keys of notifications raised (created or reactivated) this pass.")]
    pub raised: Vec<String>,
    #[orca(description = "Keys resolved in place because their finding cleared.")]
    pub cleared: Vec<String>,
}

pub fn spawn_periodic() {
    static SPAWNED: std::sync::OnceLock<()> = std::sync::OnceLock::new();
    if SPAWNED.set(()).is_err() {
        return;
    }
    drop(system::periodic::spawn(
        system::periodic::PeriodicSpec {
            name: "alerts.diagnostics",
            initial_delay: std::time::Duration::from_mins(2),
            interval: std::time::Duration::from_mins(15),
            record: system::periodic::Record::Every,
        },
        system::periodic::boxed(|| async { reconcile_diagnostics().await.map(|_| ()) }),
    ));
}

pub async fn reconcile_diagnostics() -> Result<BridgeReport> {
    let findings = diagnostics::diagnose(diagnostics::DiagnoseArgs::default()).await;
    reconcile_with(&findings)
}

fn reconcile_with(findings: &[Finding]) -> Result<BridgeReport> {
    let mut report = BridgeReport::default();
    let mut current: HashSet<String> = HashSet::new();

    for f in findings {
        if let Some(input) = raise_input_for(f) {
            current.insert(input.key.clone());
            let key = input.key.clone();
            store::raise(&input)?;
            report.raised.push(key);
        }
    }

    let active = store::list(&store::AlertFilter {
        state: Some(State::Active),
        ..store::AlertFilter::default()
    })?;
    let stale: Vec<String> = active
        .into_iter()
        .filter(|n| n.source.starts_with(SOURCE_PREFIX) && !current.contains(&n.key))
        .map(|n| n.key)
        .collect();

    for key in stale {
        store::resolve(&key)?;
        report.cleared.push(key);
    }

    report.raised.sort();
    report.cleared.sort();
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn finding(subject: &str, sev: DiagSeverity) -> Finding {
        Finding {
            source: "p".into(),
            ..diagnostics::finding("k", subject, sev, format!("{subject} cause"), "")
        }
    }

    fn with_db<T>(f: impl FnOnce() -> T) -> T {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("notify-bridge.db");
        db::with_thread_db_path(&path, || {
            db::pool::Db::process()
                .write(|_| Ok(()))
                .expect("open temp db");
            f()
        })
    }

    #[test]
    fn map_severity_skips_ok_and_info() {
        assert_eq!(map_severity(DiagSeverity::Ok), None);
        assert_eq!(map_severity(DiagSeverity::Info), None);
        assert_eq!(map_severity(DiagSeverity::Warn), Some(NotifySeverity::Warn));
        assert_eq!(
            map_severity(DiagSeverity::Crit),
            Some(NotifySeverity::Critical)
        );
    }

    #[test]
    fn a_finding_is_keyed_by_source_kind_and_subject_and_carries_its_remediation() {
        let f = finding("share-a", DiagSeverity::Crit).fix(contract::Remediation::Automatic {
            tool: "shares.patch".into(),
            args: serde_json::json!({ "id": "share-a" }).into(),
        });
        let input = raise_input_for(&f).unwrap();
        assert_eq!(input.key, "diagnostics:p:k:share-a");
        assert_eq!(input.source, "diagnostics:p");
        assert_eq!(
            (input.kind.as_str(), input.subject.as_str()),
            ("k", "share-a")
        );
        assert!(input.actionable);
        assert_eq!(input.severity, NotifySeverity::Critical);
        assert!(input.fix.and_then(|x| x.remediation).is_some());
        assert!(input.body.is_none());
        assert!(raise_input_for(&finding("ok", DiagSeverity::Ok)).is_none());
    }

    #[test]
    fn reconcile_dedupes_and_resolves_cleared_findings_in_place() {
        with_db(|| {
            reconcile_with(&[
                finding("a", DiagSeverity::Crit),
                finding("a", DiagSeverity::Crit),
                finding("b", DiagSeverity::Warn),
                finding("healthy", DiagSeverity::Ok),
            ])
            .unwrap();
            assert_eq!(
                store::list(&store::AlertFilter::default()).unwrap().len(),
                2
            );
            let b_id = store::get("diagnostics:p:k:b").unwrap().unwrap().id;

            let report = reconcile_with(&[finding("a", DiagSeverity::Crit)]).unwrap();
            assert_eq!(report.cleared, vec!["diagnostics:p:k:b"]);
            let b = store::get("diagnostics:p:k:b").unwrap().unwrap();
            assert_eq!(b.state, State::Resolved);

            reconcile_with(&[finding("b", DiagSeverity::Warn)]).unwrap();
            let b = store::get("diagnostics:p:k:b").unwrap().unwrap();
            assert_eq!((b.state, b.id), (State::Active, b_id));
        });
    }

    #[test]
    fn reconcile_leaves_suppressed_rows_alone() {
        with_db(|| {
            reconcile_with(&[finding("s", DiagSeverity::Warn)]).unwrap();
            store::suppress("diagnostics:p:k:s").unwrap();
            assert!(reconcile_with(&[]).unwrap().cleared.is_empty());
            reconcile_with(&[finding("s", DiagSeverity::Warn)]).unwrap();
            let s = store::get("diagnostics:p:k:s").unwrap().unwrap();
            assert_eq!(s.state, State::Suppressed);
        });
    }
}
