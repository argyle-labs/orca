use anyhow::Result;
use contract::diagnostics::{self, Finding, RepairSpec, Severity as DiagSeverity};
use notifications::dismissable::{
    self as store, Fix, RaiseInput, Severity as NotifySeverity, State,
};
use std::collections::HashSet;

const SOURCE_PREFIX: &str = "diagnostics:";

const fn map_severity(s: DiagSeverity) -> Option<NotifySeverity> {
    match s {
        DiagSeverity::Ok | DiagSeverity::Info => None,
        DiagSeverity::Warn => Some(NotifySeverity::Warn),
        DiagSeverity::Crit => Some(NotifySeverity::Critical),
    }
}

fn finding_key(f: &Finding) -> String {
    format!("diag:{}:{}", f.provider, f.id)
}

fn fix_from_repair(provider: &str, repair: &RepairSpec) -> Fix {
    repair.delegate.as_ref().map_or_else(
        || Fix {
            provider: Some(provider.to_owned()),
            repair_id: Some(repair.id.clone()),
            ..Default::default()
        },
        |d| Fix {
            unit: Some(d.unit.clone()),
            action: Some(d.action.clone()),
            provider: Some(provider.to_owned()),
            repair_id: Some(repair.id.clone()),
            url: None,
        },
    )
}

fn raise_input_for(f: &Finding) -> Option<RaiseInput> {
    let severity = map_severity(f.severity)?;
    let actionable = f.repair.is_some();
    let fix = f.repair.as_ref().map(|r| fix_from_repair(&f.provider, r));
    Some(RaiseInput {
        key: finding_key(f),
        source: format!("{SOURCE_PREFIX}{}", f.provider),
        source_ref: Some(f.id.clone()),
        severity,
        actionable,
        fix,
        title: f.title.clone(),
        body: Some(f.detail.clone()),
        user_id: None,
    })
}

#[derive::orca_struct(
    eq,
    default,
    no_clone,
    description = "Outcome of a bridge reconcile pass."
)]
pub struct BridgeReport {
    #[orca(description = "Keys of notifications raised (created or reactivated) this pass.")]
    pub raised: Vec<String>,
    #[orca(description = "Keys auto-dismissed because their finding cleared.")]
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
        store::dismiss(&key)?;
        report.cleared.push(key);
    }

    report.raised.sort();
    report.cleared.sort();
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;
    use contract::diagnostics::{DelegatedRepair, RepairSpec};
    use contract::unit::UnitId;

    fn finding(id: &str, provider: &str, sev: DiagSeverity, repair: Option<RepairSpec>) -> Finding {
        Finding {
            id: id.into(),
            provider: provider.into(),
            severity: sev,
            title: format!("{id} title"),
            detail: format!("{id} detail"),
            repair,
        }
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
    fn in_place_repair_becomes_provider_fix() {
        let spec = RepairSpec {
            id: "install-qemu-guest-agent".into(),
            description: "d".into(),
            automatic: false,
            privileged: true,
            delegate: None,
        };
        let fix = fix_from_repair("proxmox", &spec);
        assert_eq!(fix.provider.as_deref(), Some("proxmox"));
        assert_eq!(fix.repair_id.as_deref(), Some("install-qemu-guest-agent"));
        assert!(fix.unit.is_none() && fix.action.is_none());
    }

    #[test]
    fn delegated_repair_records_unit_and_action() {
        let spec = RepairSpec {
            id: "grow-ram".into(),
            description: "d".into(),
            automatic: false,
            privileged: true,
            delegate: Some(DelegatedRepair {
                unit: UnitId {
                    manager: "proxmox@cluster-a".into(),
                    kind: "lxc".into(),
                    id: "110".into(),
                    name: "mediabox".into(),
                },
                action: "set_resources".into(),
                payload: None,
            }),
        };
        let fix = fix_from_repair("plex", &spec);
        assert_eq!(fix.unit.map(|u| u.id), Some("110".to_owned()));
        assert_eq!(fix.action.as_deref(), Some("set_resources"));
        assert_eq!(fix.provider.as_deref(), Some("plex"));
    }

    #[test]
    fn raise_input_skips_healthy_and_sets_actionable() {
        assert!(raise_input_for(&finding("ok", "p", DiagSeverity::Ok, None)).is_none());
        assert!(raise_input_for(&finding("info", "p", DiagSeverity::Info, None)).is_none());

        let non_actionable = raise_input_for(&finding("w", "p", DiagSeverity::Warn, None)).unwrap();
        assert!(!non_actionable.actionable);
        assert_eq!(non_actionable.key, "diag:p:w");
        assert_eq!(non_actionable.source, "diagnostics:p");
        assert_eq!(non_actionable.source_ref.as_deref(), Some("w"));

        let spec = RepairSpec {
            id: "fix".into(),
            description: "d".into(),
            automatic: true,
            privileged: false,
            delegate: None,
        };
        let actionable =
            raise_input_for(&finding("c", "p", DiagSeverity::Crit, Some(spec))).unwrap();
        assert!(actionable.actionable);
        assert_eq!(actionable.severity, NotifySeverity::Critical);
        assert!(actionable.fix.is_some());
    }

    fn with_db<T>(f: impl FnOnce() -> T) -> T {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("notify-bridge.db");
        db::with_thread_db_path(&path, || {
            let conn = db::open_default().expect("open temp db");
            drop(conn);
            f()
        })
    }

    #[test]
    fn reconcile_raises_warn_plus_and_skips_healthy() {
        with_db(|| {
            let report = reconcile_with(&[
                finding("healthy", "p", DiagSeverity::Ok, None),
                finding("advisory", "p", DiagSeverity::Info, None),
                finding("degraded", "p", DiagSeverity::Warn, None),
                finding("broken", "p", DiagSeverity::Crit, None),
            ])
            .unwrap();
            assert_eq!(report.raised, vec!["diag:p:broken", "diag:p:degraded"]);
            assert!(report.cleared.is_empty());
        });
    }

    #[test]
    fn reconcile_auto_dismisses_cleared_findings() {
        with_db(|| {
            reconcile_with(&[
                finding("a", "p", DiagSeverity::Crit, None),
                finding("b", "p", DiagSeverity::Warn, None),
            ])
            .unwrap();

            let report = reconcile_with(&[finding("a", "p", DiagSeverity::Crit, None)]).unwrap();
            assert_eq!(report.raised, vec!["diag:p:a"]);
            assert_eq!(report.cleared, vec!["diag:p:b"]);

            let b = store::get("diag:p:b").unwrap().unwrap();
            assert_eq!(b.state, State::Dismissed);
        });
    }

    #[test]
    fn reconcile_leaves_suppressed_rows_alone_when_cleared() {
        with_db(|| {
            reconcile_with(&[finding("s", "p", DiagSeverity::Warn, None)]).unwrap();
            store::suppress("diag:p:s").unwrap();

            let report = reconcile_with(&[]).unwrap();
            assert!(report.cleared.is_empty(), "suppressed row is not swept");
            let s = store::get("diag:p:s").unwrap().unwrap();
            assert_eq!(s.state, State::Suppressed);

            let report = reconcile_with(&[finding("s", "p", DiagSeverity::Warn, None)]).unwrap();
            assert_eq!(report.raised, vec!["diag:p:s"]);
            let s = store::get("diag:p:s").unwrap().unwrap();
            assert_eq!(s.state, State::Suppressed);
        });
    }
}
