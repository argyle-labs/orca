use plugin_toolkit::storage::{self, MountOutcome, StorageCapability, StorageProvider};
use utils::id::Id;

use system::system_id::SystemId;

#[orca::object(
    description = "A reference to another table's row — a field that points at `<table>.id` carries the id nested under the table's name, never a bare `shareId`/`hostId` ([[no-top-level-urls-use-addresses-array]] sibling: reference-object rule)."
)]
pub struct MountRef {
    pub id: String,
}

#[orca::object(
    description = "A `mounts` placement projected for the API: the true PK `id`, the per-host `name` label, and `share` / `host` as nested id references."
)]
#[orca::object(
    omit_empty,
    description = "One of a share's canonical routes, projected onto a placement with its live state. The addressing fields (`kind`/`value`/`port`/`path`/`enabled`) come from `shares.routes`; `active` is this host's tick-observed reality for the route currently mounted at the target."
)]
pub struct MountRoute {
    pub kind: String,
    pub value: String,
    pub port: Option<u16>,
    pub path: Option<String>,
    pub enabled: bool,
    #[orca(
        description = "Present only when THIS route is the source currently mounted at the target, carrying what the tick observed on it."
    )]
    pub active: Option<ActiveRouteState>,
}

#[orca::object(omit_empty, eq)]
pub struct ActiveRouteState {
    #[orca(
        description = "Comma-joined live `-o` option tokens the kernel reports (the STORED value the tick observed, so an operator sees hard-vs-soft per host without SSHing in)."
    )]
    pub options: Option<String>,
    #[orca(
        description = "Whether the live options diverge from the share's rendered options (\"has this host drifted, still `hard`?\")."
    )]
    pub drift: bool,
}

#[orca::object(no_clone)]
pub struct StorageBackendError {
    pub provider: String,
    pub error: String,
}

pub async fn audit_relationship(
    row: &crate::replication::ReplicationRow,
) -> anyhow::Result<storage::ReplicationAudit> {
    let mode = row.replication_mode()?;
    let members = row.replication_members();
    let status = storage::resolve_replication_status(&row.provider, &row.folder, &members).await;
    Ok(storage::audit_replication(&mode, &members, status))
}

pub async fn audit_replication_id(id: &str) -> anyhow::Result<storage::ReplicationAudit> {
    let row = crate::replication::endpoint_db::list()?
        .into_iter()
        .find(|r| r.id == id || r.name == id)
        .ok_or_else(|| plugin_toolkit::runtime::missing_row_error("storage.replication", id))?;
    audit_relationship(&row).await
}

pub async fn replication_audit_for_path(
    path: &std::path::Path,
) -> anyhow::Result<Option<storage::ReplicationAudit>> {
    let desired = crate::mount_converge::desired_for_host(system::host_identity::machine_id())?;
    let covering = desired
        .iter()
        .filter(|d| path.starts_with(&d.target))
        .max_by_key(|d| d.target.len());
    match covering.and_then(|d| d.replication.as_deref()) {
        Some(id) => Ok(Some(audit_replication_id(id).await?)),
        None => Ok(None),
    }
}

pub const REPLICATION_AUDIT: &str = contract::diagnostics::audits::STORAGE_REPLICATION;

fn replication_findings()
-> utils::BoxFuture<'static, anyhow::Result<Vec<contract::diagnostics::Finding>>> {
    Box::pin(async {
        let mut out = Vec::new();
        for row in crate::replication::endpoint_db::list()? {
            let audit = audit_relationship(&row).await?;
            if audit.passed {
                continue;
            }
            let details: Vec<&str> = audit.findings.iter().map(|f| f.detail.as_str()).collect();
            out.push(contract::diagnostics::finding(
                REPLICATION_AUDIT,
                row.name.clone(),
                contract::diagnostics::Severity::Warn,
                format!("replication {} is out of its declared mode", row.name),
                details.join("; "),
            ));
        }
        Ok(out)
    })
}

pub fn register_audit() {
    contract::diagnostics::register_audit(REPLICATION_AUDIT, replication_findings);
}

#[orca::object(args, copy, eq, rename_all = "snake_case")]
pub enum StorageReplicationRepairAction {
    Rescan,
    ClearErrors,
    RecreatePath,
}

impl From<StorageReplicationRepairAction> for storage::RepairAction {
    fn from(a: StorageReplicationRepairAction) -> Self {
        match a {
            StorageReplicationRepairAction::Rescan => Self::Rescan,
            StorageReplicationRepairAction::ClearErrors => Self::ClearErrors,
            StorageReplicationRepairAction::RecreatePath => Self::RecreatePath,
        }
    }
}

#[orca::object(
    no_clone,
    description = "An export a host serves, tagged with the backend that publishes it. Flat projection of [`plugin_toolkit::storage::ExportEntry`]."
)]
#[derive(Debug, Default, Clone)]
pub struct MergedRecover {
    pub recovered: Vec<String>,
    pub still_stale: Vec<String>,
    pub healthy: Vec<String>,
    pub remounted: Vec<String>,
    pub still_missing: Vec<String>,
    pub errors: Vec<String>,
    pub no_stale_found: bool,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct RecoveryPlan {
    pub backend_calls: Vec<(String, Vec<String>)>,
    pub fallback_targets: Vec<String>,
}

pub fn plan_recovery<'a>(
    entries: impl IntoIterator<Item = (&'a str, &'a str)>,
    is_recover_capable: impl Fn(&str) -> bool,
) -> RecoveryPlan {
    use std::collections::BTreeMap;

    let mut by_backend: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for (backend, target) in entries {
        by_backend
            .entry(backend.to_owned())
            .or_default()
            .push(target.to_owned());
    }

    let mut plan = RecoveryPlan::default();
    for (name, targets) in by_backend {
        if is_recover_capable(&name) {
            plan.backend_calls.push((name, targets));
        } else {
            plan.fallback_targets.extend(targets);
        }
    }
    plan
}

fn backend_recover_capable(name: &str) -> bool {
    storage::backend(name)
        .is_some_and(|b| b.capabilities().contains(&StorageCapability::RecoverStale))
}

pub async fn recover_backends_only<'a>(
    entries: impl IntoIterator<Item = (&'a str, &'a str)>,
    timeout: std::time::Duration,
) -> MergedRecover {
    let plan = plan_recovery(entries, backend_recover_capable);
    let mut merged = MergedRecover::default();
    for (backend_name, targets) in plan.backend_calls {
        let Some(b) = storage::backend(&backend_name) else {
            continue;
        };
        match utils::invocation_scope::targeting(
            "storage",
            &backend_name,
            b.recover_stale(&targets, timeout),
        )
        .await
        {
            Ok(out) => {
                merged.recovered.extend(out.recovered);
                merged.still_stale.extend(out.still_stale);
                merged.remounted.extend(out.remounted);
                merged.still_missing.extend(out.still_missing);
                merged.errors.extend(out.errors);
            }
            Err(e) => merged
                .errors
                .push(format!("backend `{backend_name}` recover_stale: {e}")),
        }
    }
    merged.no_stale_found = merged.recovered.is_empty()
        && merged.still_stale.is_empty()
        && merged.remounted.is_empty()
        && merged.still_missing.is_empty();
    merged
}

pub async fn recover_via_backends(
    mounts: &[crate::managed_mounts::ManagedMount],
    timeout: std::time::Duration,
) -> MergedRecover {
    let mut merged = recover_backends_only(
        mounts
            .iter()
            .map(|m| (m.backend.as_str(), m.target.as_str())),
        timeout,
    )
    .await;

    let fallback_targets: Vec<String> = mounts
        .iter()
        .filter(|m| !backend_recover_capable(&m.backend))
        .map(|m| m.target.clone())
        .collect();
    if !fallback_targets.is_empty() {
        let r = crate::autofs::recover(&fallback_targets, timeout).await;
        merged.recovered.extend(r.recovered);
        merged.still_stale.extend(r.still_stale);
        merged.healthy.extend(r.healthy);
        merged.errors.extend(r.errors);
    }

    merged.no_stale_found = merged.recovered.is_empty()
        && merged.still_stale.is_empty()
        && merged.remounted.is_empty()
        && merged.still_missing.is_empty();
    merged
}

fn non_blank<'de, D: serde::Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    let s = <String as serde::Deserialize>::deserialize(d)?;
    if s.trim().is_empty() {
        return Err(serde::de::Error::custom("must not be blank"));
    }
    Ok(s)
}

fn opt_non_blank<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<String>, D::Error> {
    match <Option<String> as serde::Deserialize>::deserialize(d)? {
        Some(s) if s.trim().is_empty() => Err(serde::de::Error::custom("must not be blank")),
        other => Ok(other),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mm(name: &str, backend: &str) -> crate::managed_mounts::ManagedMount {
        crate::managed_mounts::ManagedMount {
            name: name.into(),
            backend: backend.into(),
            kind: "network_share".into(),
            source: "server1:/export/pool".into(),
            failover_sources: None,
            target: format!("/mnt/{name}"),
            fstype: "nfs4".into(),
            options: None,
            credential: None,
            remount_policy: None,
            routes: utils::route::Routes::default(),
            enabled: true,
        }
    }

    #[test]
    fn plan_routes_recover_capable_backend_and_falls_back_otherwise() {
        let mounts = [mm("a", "nfs"), mm("b", "nfs"), mm("c", "smb")];
        let plan = plan_recovery(
            mounts
                .iter()
                .map(|m| (m.backend.as_str(), m.target.as_str())),
            |name| name == "nfs",
        );
        assert_eq!(
            plan.backend_calls,
            vec![(
                "nfs".to_owned(),
                vec!["/mnt/a".to_owned(), "/mnt/b".to_owned()]
            )]
        );
        assert_eq!(plan.fallback_targets, vec!["/mnt/c".to_owned()]);
    }

    #[test]
    fn plan_unknown_backend_falls_back() {
        let mounts = [mm("a", "mystery")];
        let plan = plan_recovery(
            mounts
                .iter()
                .map(|m| (m.backend.as_str(), m.target.as_str())),
            |_| false,
        );
        assert!(plan.backend_calls.is_empty());
        assert_eq!(plan.fallback_targets, vec!["/mnt/a".to_owned()]);
    }

    #[test]
    fn plan_all_capable_produces_no_fallback() {
        let mounts = [mm("a", "nfs"), mm("b", "smb")];
        let plan = plan_recovery(
            mounts
                .iter()
                .map(|m| (m.backend.as_str(), m.target.as_str())),
            |_| true,
        );
        assert!(plan.fallback_targets.is_empty());
        assert_eq!(plan.backend_calls.len(), 2);
        assert_eq!(plan.backend_calls[0].0, "nfs");
        assert_eq!(plan.backend_calls[1].0, "smb");
    }

    #[test]
    fn plan_empty_mounts_is_empty() {
        let plan = plan_recovery(std::iter::empty(), |_| true);
        assert_eq!(plan, RecoveryPlan::default());
    }

    #[test]
    fn backend_error_serializes() {
        let e = StorageBackendError {
            provider: "nfs".into(),
            error: "boom".into(),
        };
        let v = serde_json::to_value(&e).unwrap();
        assert_eq!(v["provider"], "nfs");
        assert_eq!(v["error"], "boom");
    }

    #[test]
    fn merged_recover_default_is_empty() {
        let m = MergedRecover::default();
        assert!(m.recovered.is_empty());
        assert!(m.still_stale.is_empty());
        assert!(m.healthy.is_empty());
        assert!(m.remounted.is_empty());
        assert!(m.still_missing.is_empty());
        assert!(m.errors.is_empty());
        assert!(!m.no_stale_found);
    }

    #[test]
    fn plan_recovery_preserves_target_order_and_groups_same_backend() {
        let entries = [
            ("nfs", "/mnt/a"),
            ("smb", "/mnt/x"),
            ("nfs", "/mnt/b"),
            ("nfs", "/mnt/c"),
        ];
        let plan = plan_recovery(entries.iter().map(|(b, t)| (*b, *t)), |_| true);
        assert_eq!(plan.backend_calls[0].0, "nfs");
        assert_eq!(
            plan.backend_calls[0].1,
            vec![
                "/mnt/a".to_owned(),
                "/mnt/b".to_owned(),
                "/mnt/c".to_owned()
            ]
        );
        assert_eq!(plan.backend_calls[1].0, "smb");
        assert_eq!(plan.backend_calls[1].1, vec!["/mnt/x".to_owned()]);
    }

    #[test]
    fn mount_route_omits_none_port_path_options() {
        let r = MountRoute {
            kind: "lan_v4".into(),
            value: "10.0.0.1".into(),
            port: None,
            path: None,
            enabled: true,
            active: None,
        };
        let s = serde_json::to_string(&r).unwrap();
        assert!(!s.contains("port"));
        assert!(!s.contains("path"));
        assert!(!s.contains("active"));
        assert!(s.contains(r#""kind":"lan_v4""#));
    }

    #[test]
    fn mount_route_emits_present_port_path_options() {
        let r = MountRoute {
            kind: "lan_v4".into(),
            value: "10.0.0.1".into(),
            port: Some(2049),
            path: Some("/export".into()),
            enabled: true,
            active: Some(ActiveRouteState {
                options: Some("hard".into()),
                drift: true,
            }),
        };
        let s = serde_json::to_string(&r).unwrap();
        assert!(s.contains(r#""port":2049"#));
        assert!(s.contains(r#""path":"/export""#));
        assert!(s.contains(r#""options":"hard""#));
        assert!(s.contains(r#""drift":true"#));
    }

    #[test]
    fn mount_ref_serializes_bare_id() {
        let r = MountRef {
            id: "share-1".into(),
        };
        let s = serde_json::to_string(&r).unwrap();
        assert_eq!(s, r#"{"id":"share-1"}"#);
    }

    #[test]
    fn merged_recover_clone_is_independent() {
        let mut m = MergedRecover::default();
        m.recovered.push("/mnt/a".into());
        m.no_stale_found = true;
        let c = m.clone();
        m.recovered.push("/mnt/b".into());
        assert_eq!(c.recovered, vec!["/mnt/a".to_owned()]);
        assert!(c.no_stale_found);
    }

    #[test]
    fn backend_recover_capable_unknown_backend_is_false() {
        assert!(!backend_recover_capable("definitely-not-a-real-backend"));
    }

    fn rt() -> tokio::runtime::Runtime {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("build current-thread runtime")
    }

    #[test]
    #[serial_test::serial(storage_registry)]
    fn recover_backends_only_empty_entries_reports_no_stale() {
        let out = rt().block_on(recover_backends_only(
            std::iter::empty(),
            std::time::Duration::from_secs(1),
        ));
        assert!(out.recovered.is_empty());
        assert!(out.still_stale.is_empty());
        assert!(out.remounted.is_empty());
        assert!(out.still_missing.is_empty());
        assert!(out.errors.is_empty());
        assert!(out.no_stale_found, "no entries → nothing stale");
    }

    #[test]
    #[serial_test::serial(storage_registry)]
    fn recover_backends_only_unknown_backend_is_skipped() {
        let entries = [("mystery-backend", "/mnt/a")];
        let out = rt().block_on(recover_backends_only(
            entries.iter().map(|(b, t)| (*b, *t)),
            std::time::Duration::from_secs(1),
        ));
        assert!(out.recovered.is_empty());
        assert!(out.errors.is_empty());
        assert!(out.no_stale_found);
    }

    struct FakeBackend {
        name: String,
        caps: Vec<StorageCapability>,
    }

    #[orca::seam]
    impl storage::StorageBackend for FakeBackend {
        fn name(&self) -> &str {
            &self.name
        }
        fn kind(&self) -> storage::StorageKind {
            storage::StorageKind::NetworkShare
        }
        fn capabilities(&self) -> Vec<StorageCapability> {
            self.caps.clone()
        }
        fn endpoint(&self) -> String {
            format!("fake://{}", self.name)
        }
        async fn list_shares(&self) -> Result<Vec<storage::Share>, storage::StorageError> {
            Ok(vec![storage::Share {
                id: "exp-1".into(),
                source: "primary:/srv/data".into(),
                target: Some("/mnt/data".into()),
                fstype: "nfs4".into(),
                mounted: true,
                kind: storage::ShareKind::Export,
                path: None,
                members: Vec::new(),
                access: storage::ShareAccess::Unknown,
                health: storage::ShareHealth::Unknown,
            }])
        }
        async fn unmount(&self, target: &str) -> Result<MountOutcome, storage::StorageError> {
            Ok(MountOutcome {
                target: target.to_owned(),
                mounted: false,
                recovered: false,
                detail: Some("unmounted by fake".into()),
            })
        }
        async fn recover_stale(
            &self,
            _watch: &[String],
            _health_timeout: std::time::Duration,
        ) -> Result<storage::RecoverOutcome, storage::StorageError> {
            Ok(storage::RecoverOutcome {
                recovered: vec!["/mnt/data".into()],
                still_stale: vec!["/mnt/stuck".into()],
                remounted: vec!["/mnt/absent".into()],
                still_missing: vec![],
                errors: vec![],
                no_stale_found: false,
            })
        }
    }

    fn with_backend<T>(name: &str, caps: &[StorageCapability], f: impl FnOnce() -> T) -> T {
        let _reg = crate::test_storage::Registered::new(std::sync::Arc::new(FakeBackend {
            name: name.to_owned(),
            caps: caps.to_vec(),
        }));
        f()
    }

    #[test]
    fn export_write_tools_are_admin_and_peer_dispatchable() {
        for t in ["storage.export.update", "storage.export.delete"] {
            assert_eq!(dispatch::required_role(t), Some("admin"), "{t}");
            assert!(dispatch::remote_ok_names().contains(&t), "{t}");
        }
    }

    #[test]
    #[serial_test::serial(storage_registry)]
    fn backend_recover_capable_true_for_registered_capable_backend() {
        use plugin_toolkit::storage::StorageCapability;
        let (capable, incapable) =
            with_backend("fake-recover", &[StorageCapability::RecoverStale], || {
                (
                    backend_recover_capable("fake-recover"),
                    backend_recover_capable("nope"),
                )
            });
        assert!(capable);
        assert!(!incapable);
    }

    #[test]
    #[serial_test::serial(storage_registry)]
    fn recover_backends_only_runs_capable_backend_and_merges_outcome() {
        use plugin_toolkit::storage::StorageCapability;
        let merged = with_backend("fake-recover2", &[StorageCapability::RecoverStale], || {
            rt().block_on(recover_backends_only(
                std::iter::once(("fake-recover2", "/mnt/data")),
                std::time::Duration::from_secs(1),
            ))
        });
        assert_eq!(merged.recovered, vec!["/mnt/data"]);
        assert_eq!(merged.still_stale, vec!["/mnt/stuck"]);
        assert_eq!(merged.remounted, vec!["/mnt/absent"]);
        assert!(!merged.no_stale_found);
    }

    #[test]
    #[serial_test::serial(storage_registry)]
    fn recover_via_backends_uses_capable_backend_no_autofs_fallback() {
        use plugin_toolkit::storage::StorageCapability;
        let mounts = vec![mm("/mnt/data", "fake-recover3")];
        let merged = with_backend("fake-recover3", &[StorageCapability::RecoverStale], || {
            rt().block_on(recover_via_backends(
                &mounts,
                std::time::Duration::from_secs(1),
            ))
        });
        assert!(merged.recovered.contains(&"/mnt/data".to_owned()));
        assert!(merged.remounted.contains(&"/mnt/absent".to_owned()));
        assert!(!merged.no_stale_found);
    }
}
