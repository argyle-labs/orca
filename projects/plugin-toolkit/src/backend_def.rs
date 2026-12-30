use serde_json as sj;

pub const EMPTY_BACKENDS: &str = "[]";

pub const EMPTY_SCHEMAS: &str = "null";

#[must_use]
pub fn schemas_json(namespace: &str, tables: Vec<crate::abi::TableDef>) -> String {
    let decl = crate::abi::SchemaDecl {
        namespace: namespace.to_owned(),
        tables,
    };
    sj::to_string(&decl).unwrap_or_else(|_| EMPTY_SCHEMAS.to_owned())
}

#[must_use]
pub fn backends_json(defs: &[crate::abi::BackendDef]) -> String {
    sj::to_string(defs).unwrap_or_else(|_| "[]".to_owned())
}

pub fn media_backend_def(
    backend: &dyn crate::media::MediaBackend,
    invoke_prefix: &str,
) -> crate::abi::BackendDef {
    let capabilities = backend
        .capabilities()
        .iter()
        .map(|c| c.as_str().to_owned())
        .collect();

    crate::abi::BackendDef {
        domain: "media".to_owned(),
        name: backend.name().to_owned(),
        kind: backend.media_type().as_str().to_owned(),
        endpoint: backend.endpoint(),
        capabilities,
        invoke_prefix: invoke_prefix.to_owned(),
        ..Default::default()
    }
}

pub fn storage_backend_def(
    backend: &dyn crate::storage::StorageBackend,
    invoke_prefix: &str,
) -> crate::abi::BackendDef {
    use crate::storage::{MountStyle, StorageCapability, StorageKind};

    let kind = match backend.kind() {
        StorageKind::NetworkShare => "network_share",
        StorageKind::DiskStorage => "disk_storage",
        StorageKind::Object => "object",
    };
    let mount_style = match backend.mount_style() {
        MountStyle::KernelMount => "kernel_mount",
        MountStyle::UserspaceProcess => "userspace_process",
    };
    let capabilities = backend
        .capabilities()
        .into_iter()
        .map(|c| {
            match c {
                StorageCapability::List => "list",
                StorageCapability::Exports => "exports",
                StorageCapability::ExportWrite => "export_write",
                StorageCapability::Mount => "mount",
                StorageCapability::Unmount => "unmount",
                StorageCapability::Usage => "usage",
                StorageCapability::Create => "create",
                StorageCapability::Remove => "remove",
                StorageCapability::RecoverStale => "recover_stale",
            }
            .to_owned()
        })
        .collect();

    crate::abi::BackendDef {
        domain: "storage".to_owned(),
        name: backend.name().to_owned(),
        kind: kind.to_owned(),
        endpoint: backend.endpoint(),
        capabilities,
        invoke_prefix: invoke_prefix.to_owned(),
        mount_style: mount_style.to_owned(),
        net_fstypes: backend.net_fstypes(),
        default_source_port: backend.default_source_port(),
        ..Default::default()
    }
}

pub fn service_backend_def(
    backend: &dyn crate::service::ServiceBackend,
    invoke_prefix: &str,
) -> crate::abi::BackendDef {
    let runtimes = backend
        .runtimes()
        .into_iter()
        .map(crate::service::runtime_str)
        .collect::<Vec<_>>()
        .join(",");
    let capabilities = backend
        .capabilities()
        .iter()
        .map(|c| c.as_str().to_owned())
        .collect();
    let backup_spec = backend.backup_spec();

    crate::abi::BackendDef {
        domain: "service".to_owned(),
        name: backend.provider().to_owned(),
        kind: backend.default_port().to_string(),
        runtime: runtimes,
        endpoint: backend.endpoint(),
        capabilities,
        invoke_prefix: invoke_prefix.to_owned(),
        backup_include: backup_spec.include,
        backup_exclude: backup_spec.exclude,
        ..Default::default()
    }
}

#[must_use]
pub fn replication_backend_def(name: &str, invoke_prefix: &str) -> crate::abi::BackendDef {
    crate::abi::BackendDef {
        domain: "replication".to_owned(),
        name: name.to_owned(),
        invoke_prefix: invoke_prefix.to_owned(),
        ..Default::default()
    }
}

#[must_use]
pub fn mount_table_backend_def(name: &str, invoke_prefix: &str) -> crate::abi::BackendDef {
    crate::abi::BackendDef {
        domain: "mount_table".to_owned(),
        name: name.to_owned(),
        capabilities: vec![crate::storage::mount_table::MOUNT_TABLE_OP.to_owned()],
        invoke_prefix: invoke_prefix.to_owned(),
        ..Default::default()
    }
}

const fn verb_capability(verb: contract::unit::Verb) -> &'static str {
    use crate::contract::unit::Verb;
    match verb {
        Verb::List => "list",
        Verb::Detail => "detail",
        Verb::Create => "create",
        Verb::Update => "update",
        Verb::Delete => "delete",
        Verb::Upsert => "upsert",
    }
}

pub fn unit_backend_def(
    provider: &dyn contract::unit::UnitProvider,
    invoke_prefix: &str,
) -> crate::abi::BackendDef {
    let decls = provider.declarations();
    let runtime = decls
        .iter()
        .map(|d| d.kind.clone())
        .collect::<Vec<_>>()
        .join(",");
    let mut capabilities = decls
        .iter()
        .flat_map(|d| d.verbs.iter().map(|v| verb_capability(v.verb).to_owned()))
        .collect::<Vec<_>>();
    capabilities.sort();
    capabilities.dedup();

    crate::abi::BackendDef {
        domain: "unit".to_owned(),
        name: provider.name().to_owned(),
        kind: String::new(),
        runtime,
        endpoint: String::new(),
        capabilities,
        invoke_prefix: invoke_prefix.to_owned(),
        ..Default::default()
    }
}

#[must_use]
pub fn topology_backend_def(name: &str, invoke_prefix: &str) -> crate::abi::BackendDef {
    crate::abi::BackendDef {
        domain: "topology".to_owned(),
        name: name.to_owned(),
        kind: String::new(),
        runtime: String::new(),
        endpoint: String::new(),
        capabilities: vec![contract::topology::TopologyCollectorOp::COLLECT_CLAIMS.to_owned()],
        invoke_prefix: invoke_prefix.to_owned(),
        ..Default::default()
    }
}

#[must_use]
pub fn tunnel_backend_def(name: &str) -> crate::abi::BackendDef {
    crate::abi::BackendDef {
        domain: "tunnel".to_owned(),
        name: name.to_owned(),
        invoke_prefix: format!("tunnel.__backend.{name}"),
        ..Default::default()
    }
}

#[must_use]
pub fn vpn_backend_def(name: &str) -> crate::abi::BackendDef {
    crate::abi::BackendDef {
        domain: "vpn".to_owned(),
        name: name.to_owned(),
        invoke_prefix: format!("vpn.__backend.{name}"),
        ..Default::default()
    }
}

#[must_use]
pub fn provider_backend_def(domain: &str, name: &str) -> crate::abi::BackendDef {
    crate::abi::BackendDef {
        domain: domain.to_owned(),
        name: name.to_owned(),
        invoke_prefix: format!("{domain}.__backend.{name}"),
        ..Default::default()
    }
}

#[must_use]
pub fn host_facts_backend_def(name: &str, invoke_prefix: &str) -> crate::abi::BackendDef {
    crate::abi::BackendDef {
        domain: "host_facts".to_owned(),
        name: name.to_owned(),
        kind: String::new(),
        runtime: String::new(),
        endpoint: String::new(),
        capabilities: vec![contract::host_facts::HostFactsProviderOp::GET_FACTS.to_owned()],
        invoke_prefix: invoke_prefix.to_owned(),
        ..Default::default()
    }
}

fn secrets_backend_ops() -> Vec<String> {
    use crate::contract::secrets_backend::SecretsBackendOp;
    [
        SecretsBackendOp::RESOLVE,
        SecretsBackendOp::CAPABILITIES,
        SecretsBackendOp::PUT,
        SecretsBackendOp::RESTORE_PREVIOUS,
    ]
    .into_iter()
    .map(str::to_owned)
    .collect()
}

#[must_use]
pub fn secrets_backend_def(kind: &str, invoke_prefix: &str) -> crate::abi::BackendDef {
    crate::abi::BackendDef {
        domain: "secrets_backend".to_owned(),
        name: kind.to_owned(),
        kind: String::new(),
        runtime: String::new(),
        endpoint: String::new(),
        capabilities: secrets_backend_ops(),
        invoke_prefix: invoke_prefix.to_owned(),
        ..Default::default()
    }
}

#[must_use]
pub fn service_identity_backend_def(name: &str, invoke_prefix: &str) -> crate::abi::BackendDef {
    crate::abi::BackendDef {
        domain: "service_identity".to_owned(),
        name: name.to_owned(),
        kind: String::new(),
        runtime: String::new(),
        endpoint: String::new(),
        capabilities: vec![
            contract::service_identity::ServiceIdentityProviderOp::LIST_REGISTRATIONS.to_owned(),
        ],
        invoke_prefix: invoke_prefix.to_owned(),
        ..Default::default()
    }
}

#[must_use]
pub fn backup_kind_backend_def(kind: &str, invoke_prefix: &str) -> crate::abi::BackendDef {
    crate::abi::BackendDef {
        domain: "backup_kind".to_owned(),
        name: kind.to_owned(),
        kind: kind.to_owned(),
        runtime: String::new(),
        endpoint: String::new(),
        capabilities: vec![
            "instances".to_owned(),
            "layout".to_owned(),
            "backup".to_owned(),
            "restore".to_owned(),
        ],
        invoke_prefix: invoke_prefix.to_owned(),
        ..Default::default()
    }
}

#[must_use]
pub fn syncable_backup_kind_backend_def(kind: &str, invoke_prefix: &str) -> crate::abi::BackendDef {
    let mut def = backup_kind_backend_def(kind, invoke_prefix);
    def.capabilities
        .push(contract::backup::wire::CAP_SYNCABLE.to_owned());
    def
}

#[must_use]
pub fn backup_target_backend_def(kind: &str, invoke_prefix: &str) -> crate::abi::BackendDef {
    crate::abi::BackendDef {
        domain: "backup_target".to_owned(),
        name: kind.to_owned(),
        kind: kind.to_owned(),
        runtime: String::new(),
        endpoint: String::new(),
        capabilities: vec![
            "open".to_owned(),
            "sync".to_owned(),
            "refresh".to_owned(),
            "fits".to_owned(),
            "default_retention".to_owned(),
            "default_schedule".to_owned(),
            "available".to_owned(),
            "backing_key".to_owned(),
        ],
        invoke_prefix: invoke_prefix.to_owned(),
        ..Default::default()
    }
}

pub fn deploy_backend_def(
    target: &dyn crate::deploy_target::DeployTarget,
    invoke_prefix: &str,
) -> crate::abi::BackendDef {
    let capabilities = target
        .capabilities()
        .iter()
        .map(|c| c.as_str().to_owned())
        .collect();

    crate::abi::BackendDef {
        domain: "deploy_target".to_owned(),
        name: target.host().to_owned(),
        kind: target.kind().as_str().to_owned(),
        runtime: target.runtime().as_str().to_owned(),
        endpoint: target.endpoint(),
        capabilities,
        provisioning: target.provisioning(),
        data_roots: target.data_roots(),
        invoke_prefix: invoke_prefix.to_owned(),
        ..Default::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tunnel_defs_carry_domain_and_prefix() {
        let d = tunnel_backend_def("opnsense");
        assert_eq!(d.domain, "tunnel");
        assert_eq!(d.invoke_prefix, "tunnel.__backend.opnsense");
        let d = vpn_backend_def("pia");
        assert_eq!(d.domain, "vpn");
        assert_eq!(d.invoke_prefix, "vpn.__backend.pia");
    }

    #[test]
    fn schemas_json_serializes_a_declaration_the_daemon_parses() {
        use crate::abi::{ColumnConstraints, ColumnDef, TableDef};
        let table = TableDef {
            table: "deploy_target".to_owned(),
            columns: vec![
                ColumnDef {
                    name: "id".to_owned(),
                    sql_type: "TEXT".to_owned(),
                    constraints: ColumnConstraints {
                        not_null: true,
                        primary_key: true,
                    },
                    default: None,
                    secret: false,
                },
                ColumnDef {
                    name: "cores".to_owned(),
                    sql_type: "INTEGER".to_owned(),
                    constraints: ColumnConstraints {
                        not_null: true,
                        primary_key: false,
                    },
                    default: Some("1".to_owned()),
                    secret: false,
                },
            ],
            indexes: vec![],
        };
        let json = schemas_json("proxmox", vec![table]);
        let decl: crate::abi::SchemaDecl =
            serde_json::from_str(&json).expect("schemas_json is a valid SchemaDecl");
        assert_eq!(decl.namespace, "proxmox");
        assert_eq!(decl.tables.len(), 1);
        assert_eq!(decl.tables[0].table, "deploy_target");
        assert_eq!(decl.tables[0].columns.len(), 2);
        assert!(decl.tables[0].columns[0].constraints.primary_key);
    }

    #[test]
    fn empty_schemas_declares_nothing_and_an_unnamed_namespace_is_refused() {
        let decl: Option<crate::abi::SchemaDecl> =
            serde_json::from_str(EMPTY_SCHEMAS).expect("EMPTY_SCHEMAS parses");
        assert!(decl.is_none());
        assert!(
            serde_json::from_str::<crate::abi::SchemaDecl>(r#"{"namespace":"","tables":[]}"#)
                .is_err()
        );
    }

    use crate::contract::BoxFuture;
    use crate::contract::unit::{
        KindDeclaration, UnitDescriptor, UnitProvider, VerbArgs, VerbDecl, VerbOutcome,
    };

    struct DemoProvider;

    impl UnitProvider for DemoProvider {
        fn name(&self) -> &'static str {
            "demo"
        }
        fn declarations(&self) -> Vec<KindDeclaration> {
            vec![
                KindDeclaration {
                    kind: "stack".into(),
                    backup_spec: None,
                    verbs: vec![VerbDecl::list(), VerbDecl::detail()],
                },
                KindDeclaration {
                    kind: "container".into(),
                    backup_spec: None,
                    verbs: vec![VerbDecl::list()],
                },
            ]
        }
        fn units(&self) -> BoxFuture<'_, anyhow::Result<Vec<UnitDescriptor>>> {
            Box::pin(async { Ok(vec![]) })
        }
        fn invoke(&self, _args: VerbArgs) -> BoxFuture<'_, anyhow::Result<VerbOutcome>> {
            Box::pin(async { anyhow::bail!("not exercised by this test") })
        }
    }

    #[test]
    fn unit_backend_def_is_derived_from_the_provider() {
        let def = unit_backend_def(&DemoProvider, "demo.__unit");
        assert_eq!(def.domain, "unit");
        assert_eq!(def.name, "demo");
        assert_eq!(def.invoke_prefix, "demo.__unit");
        assert_eq!(def.runtime, "stack,container");
        assert_eq!(def.capabilities, vec!["detail", "list"]);
    }

    #[test]
    fn unit_backends_json_wraps_the_def_in_a_one_element_array() {
        let json = backends_json(&[unit_backend_def(&DemoProvider, "demo.__unit")]);
        assert!(json.starts_with('['));
        assert!(json.contains("\"domain\":\"unit\""));
        assert!(json.contains("\"name\":\"demo\""));
    }

    #[test]
    fn topology_backend_def_advertises_the_collect_op() {
        let def = topology_backend_def("demo", "demo");
        assert_eq!(def.domain, "topology");
        assert_eq!(def.name, "demo");
        assert_eq!(def.invoke_prefix, "demo");
        assert_eq!(
            def.capabilities,
            vec![contract::topology::TopologyCollectorOp::COLLECT_CLAIMS.to_owned()]
        );
    }

    #[test]
    fn empty_backends_is_an_empty_json_array() {
        assert_eq!(EMPTY_BACKENDS, "[]");
        let v: Vec<crate::abi::BackendDef> =
            serde_json::from_str(EMPTY_BACKENDS).expect("EMPTY_BACKENDS parses");
        assert!(v.is_empty());
    }

    #[test]
    fn topology_backends_json_wraps_the_def() {
        let json = backends_json(&[topology_backend_def("demo", "demo")]);
        assert!(json.starts_with('['));
        assert!(json.contains("\"domain\":\"topology\""));
        assert!(json.contains(&format!(
            "\"{}\"",
            contract::topology::TopologyCollectorOp::COLLECT_CLAIMS
        )));
    }

    #[test]
    fn mount_table_backend_def_advertises_the_mount_table_op() {
        let def = mount_table_backend_def("walrus", "mount_table.__backend.walrus");
        assert_eq!(def.domain, "mount_table");
        assert_eq!(def.name, "walrus");
        assert_eq!(def.invoke_prefix, "mount_table.__backend.walrus");
        assert_eq!(def.capabilities, ["mount_table"]);
    }

    #[test]
    fn host_facts_backend_def_advertises_the_facts_op() {
        let def = host_facts_backend_def("demo", "demo.__facts");
        assert_eq!(def.domain, "host_facts");
        assert_eq!(def.name, "demo");
        assert_eq!(def.invoke_prefix, "demo.__facts");
        assert!(def.kind.is_empty());
        assert!(def.runtime.is_empty());
        assert!(def.endpoint.is_empty());
        assert_eq!(
            def.capabilities,
            vec![contract::host_facts::HostFactsProviderOp::GET_FACTS.to_owned()]
        );
    }

    #[test]
    fn secrets_backends_json_wraps_the_def() {
        let json = backends_json(&[secrets_backend_def("onepassword", "op")]);
        assert!(json.contains("\"domain\":\"secrets_backend\""));
        assert!(json.contains("\"name\":\"onepassword\""));
        assert!(json.contains("\"invoke_prefix\":\"op\""));
    }

    #[test]
    fn service_identity_backend_def_and_json() {
        let def = service_identity_backend_def("demo", "demo.__si");
        assert_eq!(def.domain, "service_identity");
        assert_eq!(def.name, "demo");
        assert_eq!(def.invoke_prefix, "demo.__si");
        assert_eq!(
            def.capabilities,
            vec![
                contract::service_identity::ServiceIdentityProviderOp::LIST_REGISTRATIONS
                    .to_owned()
            ]
        );
        let json = backends_json(&[service_identity_backend_def("demo", "demo.__si")]);
        assert!(json.contains("\"domain\":\"service_identity\""));
        assert!(json.contains("\"name\":\"demo\""));
    }

    #[test]
    fn backup_kind_backend_def_sets_name_equal_kind_and_four_ops() {
        let def = backup_kind_backend_def("vm", "proxmox.__backup_kind.vm");
        assert_eq!(def.domain, "backup_kind");
        assert_eq!(def.name, "vm");
        assert_eq!(def.kind, "vm");
        assert_eq!(def.invoke_prefix, "proxmox.__backup_kind.vm");
        assert_eq!(
            def.capabilities,
            vec!["instances", "layout", "backup", "restore"]
        );
        let json = backends_json(&[backup_kind_backend_def("vm", "proxmox.__backup_kind.vm")]);
        assert!(json.contains("\"domain\":\"backup_kind\""));
        assert!(json.contains("\"kind\":\"vm\""));
    }

    #[test]
    fn syncable_backup_kind_backend_def_adds_the_capability() {
        let plain = backup_kind_backend_def("game-saves", "raccoon.__backup_kind.game-saves");
        assert!(!plain.capabilities.iter().any(|c| c == "syncable"));
        let def =
            syncable_backup_kind_backend_def("game-saves", "raccoon.__backup_kind.game-saves");
        assert_eq!(def.name, def.kind);
        assert!(def.capabilities.iter().any(|c| c == "syncable"));
        assert_eq!(def.capabilities.len(), plain.capabilities.len() + 1);
    }

    #[test]
    fn backup_target_backend_def_sets_name_equal_kind_and_eight_ops() {
        let def = backup_target_backend_def("nfs", "core.__backup_target.nfs");
        assert_eq!(def.domain, "backup_target");
        assert_eq!(def.name, "nfs");
        assert_eq!(def.kind, "nfs");
        assert_eq!(
            def.capabilities,
            vec![
                "open",
                "sync",
                "refresh",
                "fits",
                "default_retention",
                "default_schedule",
                "available",
                "backing_key",
            ]
        );
        let json = backends_json(&[backup_target_backend_def("nfs", "core.__backup_target.nfs")]);
        assert!(json.contains("\"domain\":\"backup_target\""));
        assert!(json.contains("\"name\":\"nfs\""));
    }

    use crate::storage::{MountStyle, StorageBackend, StorageCapability, StorageKind};

    struct MockStorage;

    impl StorageBackend for MockStorage {
        fn name(&self) -> &'static str {
            "nfs"
        }
        fn kind(&self) -> StorageKind {
            StorageKind::NetworkShare
        }
        fn capabilities(&self) -> Vec<StorageCapability> {
            vec![
                StorageCapability::List,
                StorageCapability::Mount,
                StorageCapability::Unmount,
            ]
        }
        fn endpoint(&self) -> String {
            "nfs://nas-11".into()
        }
        fn mount_style(&self) -> MountStyle {
            MountStyle::KernelMount
        }
        fn net_fstypes(&self) -> Vec<String> {
            vec!["nfs4".into(), "nfs".into()]
        }
        fn default_source_port(&self) -> Option<u16> {
            Some(2049)
        }
    }

    #[test]
    fn storage_backend_def_is_derived_from_the_backend() {
        let def = storage_backend_def(&MockStorage, "nfs.__storage");
        assert_eq!(def.domain, "storage");
        assert_eq!(def.name, "nfs");
        assert_eq!(def.kind, "network_share");
        assert_eq!(def.endpoint, "nfs://nas-11");
        assert_eq!(def.mount_style, "kernel_mount");
        assert_eq!(def.capabilities, vec!["list", "mount", "unmount"]);
        assert_eq!(def.net_fstypes, vec!["nfs4".to_owned(), "nfs".to_owned()]);
        assert_eq!(def.default_source_port, Some(2049));
        assert_eq!(def.invoke_prefix, "nfs.__storage");

        let json = backends_json(&[storage_backend_def(&MockStorage, "nfs.__storage")]);
        assert!(json.contains("\"domain\":\"storage\""));
        assert!(json.contains("\"kind\":\"network_share\""));
        assert!(json.contains("\"mount_style\":\"kernel_mount\""));
    }

    use crate::service::{Runtime as SvcRuntime, ServiceBackend, ServiceCapability};

    struct MockService;

    impl ServiceBackend for MockService {
        fn provider(&self) -> &'static str {
            "audiobookshelf"
        }
        fn runtimes(&self) -> Vec<SvcRuntime> {
            vec![SvcRuntime::Docker, SvcRuntime::Lxc]
        }
        fn default_port(&self) -> u16 {
            13378
        }
        fn capabilities(&self) -> Vec<ServiceCapability> {
            vec![ServiceCapability::Deploy, ServiceCapability::Status]
        }
        fn endpoint(&self) -> String {
            "http://abs:13378".into()
        }
    }

    #[test]
    fn service_backend_def_is_derived_from_the_backend() {
        let def = service_backend_def(&MockService, "abs.__service");
        assert_eq!(def.domain, "service");
        assert_eq!(def.name, "audiobookshelf");
        assert_eq!(def.kind, "13378");
        assert_eq!(def.runtime, "docker,lxc");
        assert_eq!(def.endpoint, "http://abs:13378");
        assert_eq!(def.capabilities, vec!["deploy", "status"]);
        assert_eq!(def.invoke_prefix, "abs.__service");
        assert!(def.backup_include.is_empty());

        let json = backends_json(&[service_backend_def(&MockService, "abs.__service")]);
        assert!(json.contains("\"domain\":\"service\""));
        assert!(json.contains("\"runtime\":\"docker,lxc\""));
    }

    struct MockServiceWithDataPaths;

    impl ServiceBackend for MockServiceWithDataPaths {
        fn provider(&self) -> &'static str {
            "immich"
        }
        fn runtimes(&self) -> Vec<SvcRuntime> {
            vec![SvcRuntime::Docker]
        }
        fn default_port(&self) -> u16 {
            2283
        }
        fn data_paths(&self) -> Vec<String> {
            vec!["/config".to_owned()]
        }
    }

    #[test]
    fn service_backend_def_carries_backup_spec_from_data_paths() {
        let def = service_backend_def(&MockServiceWithDataPaths, "immich.__service");
        assert_eq!(def.backup_include, vec!["/config".to_owned()]);
        assert!(def.backup_exclude.is_empty());
    }

    #[test]
    fn secrets_backend_def_advertises_resolve_and_write_ops() {
        let def = secrets_backend_def("onepassword", "op");
        assert_eq!(def.domain, "secrets_backend");
        assert_eq!(def.name, "onepassword");
        assert_eq!(def.invoke_prefix, "op");
        assert_eq!(
            def.capabilities,
            vec!["resolve", "capabilities", "put", "restore"]
        );
    }

    use crate::deploy_target::{
        DeployCapability, DeployError, DeployOutcome, DeployTarget, Runtime, TargetKind,
        WorkloadSpec,
    };

    struct MockDeploy;

    #[crate::async_trait::async_trait]
    impl DeployTarget for MockDeploy {
        fn host(&self) -> &'static str {
            "host-d"
        }
        fn runtime(&self) -> Runtime {
            Runtime::Docker
        }
        fn kind(&self) -> TargetKind {
            TargetKind::Dockge
        }
        fn capabilities(&self) -> Vec<DeployCapability> {
            vec![
                DeployCapability::Launch,
                DeployCapability::Stop,
                DeployCapability::Restart,
            ]
        }
        fn endpoint(&self) -> String {
            "dockge://host-d:5001".into()
        }
        async fn launch(&self, spec: &WorkloadSpec) -> Result<DeployOutcome, DeployError> {
            Ok(DeployOutcome::in_state(&spec.name, "running").with_id("42"))
        }
        async fn stop(&self, workload: &str) -> Result<DeployOutcome, DeployError> {
            Ok(DeployOutcome::in_state(workload, "stopped"))
        }
        async fn restart(&self, workload: &str) -> Result<DeployOutcome, DeployError> {
            Ok(DeployOutcome::in_state(workload, "running"))
        }
    }

    #[test]
    fn deploy_backend_def_is_derived_from_the_target() {
        let def = deploy_backend_def(&MockDeploy, "dockge.__deploy.host-d");
        assert_eq!(def.domain, "deploy_target");
        assert_eq!(def.name, "host-d");
        assert_eq!(def.runtime, "docker");
        assert_eq!(def.kind, "dockge");
        assert_eq!(def.endpoint, "dockge://host-d:5001");
        assert_eq!(def.invoke_prefix, "dockge.__deploy.host-d");
        assert_eq!(def.capabilities, vec!["launch", "stop", "restart"]);

        let json = backends_json(&[deploy_backend_def(&MockDeploy, "dockge.__deploy.host-d")]);
        assert!(json.contains("\"domain\":\"deploy_target\""));
        assert!(json.contains("\"runtime\":\"docker\""));
    }

    #[cfg(feature = "in-process")]
    fn register_bridged(
        def: &crate::abi::BackendDef,
        target: std::sync::Arc<dyn DeployTarget + Send + Sync>,
    ) {
        use crate::deploy_target::{self, InvokeThunk, dispatch_op, register_from_def};
        let thunk: InvokeThunk = std::sync::Arc::new(move |op: &str, args_json: String, _call| {
            let args =
                sj::from_str(&args_json).map_err(|e| DeployError::Transport(format!("{e}")))?;
            match futures_block(dispatch_op(target.as_ref(), op, args)) {
                Ok(v) => sj::to_string(&v).map_err(|e| DeployError::Transport(format!("{e}"))),
                Err(v) => Err(DeployError::Transport(match v {
                    sj::Value::String(s) => s,
                    other @ (sj::Value::Null
                    | sj::Value::Bool(_)
                    | sj::Value::Number(_)
                    | sj::Value::Array(_)
                    | sj::Value::Object(_)) => other.to_string(),
                })),
            }
        });
        register_from_def(
            ::utils::id::Id::mint(),
            deploy_target::BackendSpec {
                host: def.name.clone(),
                runtime: &def.runtime,
                kind: &def.kind,
                endpoint: def.endpoint.clone(),
                capabilities: &def.capabilities,
                provisioning: def.provisioning.clone(),
                data_roots: def.data_roots.clone(),
            },
            thunk,
        )
        .expect("register deploy target from def");
    }

    #[cfg(feature = "in-process")]
    #[test]
    fn deploy_backend_def_registers_and_answers_through_dispatch() {
        use crate::deploy_target::{TargetId, target_by_triple as lookup_target};
        use std::sync::Arc;

        let def = deploy_backend_def(&MockDeploy, "dockge.__deploy.host-d");

        register_bridged(&def, Arc::new(MockDeploy));

        let id = TargetId {
            host: "host-d".into(),
            runtime: Runtime::Docker,
            kind: TargetKind::Dockge,
        };
        let proxy = lookup_target(&id).expect("registered target is retrievable");
        assert!(proxy.supports(DeployCapability::Launch));

        let spec = WorkloadSpec::new("web");
        let launched =
            crate::reactor::block_on(async { proxy.launch(&spec).await }).expect("launch");
        assert_eq!(launched.workload, "web");
        assert_eq!(launched.id.as_deref(), Some("42"));
        assert_eq!(launched.state.as_deref(), Some("running"));

        let stopped = crate::reactor::block_on(async { proxy.stop("web").await }).expect("stop");
        assert_eq!(stopped.state.as_deref(), Some("stopped"));
        let restarted =
            crate::reactor::block_on(async { proxy.restart("web").await }).expect("restart");
        assert_eq!(restarted.state.as_deref(), Some("running"));

        assert!(deploy_target::deregister_target(&id));
    }

    struct MockProxmox {
        provisioning: crate::deploy_target::ProvisioningConfig,
    }

    #[crate::async_trait::async_trait]
    impl DeployTarget for MockProxmox {
        fn host(&self) -> &'static str {
            "host-e"
        }
        fn runtime(&self) -> Runtime {
            Runtime::Lxc
        }
        fn kind(&self) -> TargetKind {
            TargetKind::Proxmox
        }
        fn capabilities(&self) -> Vec<DeployCapability> {
            vec![DeployCapability::Launch]
        }
        fn endpoint(&self) -> String {
            "proxmox:pve/lxc".into()
        }
        fn provisioning(&self) -> Option<crate::deploy_target::ProvisioningConfig> {
            Some(self.provisioning.clone())
        }
        async fn launch(&self, spec: &WorkloadSpec) -> Result<DeployOutcome, DeployError> {
            let crate::deploy_target::ProvisioningConfig::Proxmox(p) = self
                .provisioning()
                .ok_or_else(|| DeployError::Other("proxmox target missing provisioning".into()))?;
            Ok(DeployOutcome::in_state(&spec.name, "running")
                .with_id("101")
                .with_detail(format!("node={} cores={}", p.node, p.cores)))
        }
    }

    fn sample_proxmox_provisioning() -> crate::deploy_target::ProvisioningConfig {
        crate::deploy_target::ProvisioningConfig::Proxmox(
            crate::deploy_target::ProxmoxProvisioning {
                node: "pve".into(),
                endpoint: "https://pve:8006".into(),
                storage: "local-lvm".into(),
                cores: 4,
                memory_mb: 8192,
            },
        )
    }

    #[test]
    fn deploy_backend_def_carries_provisioning_from_the_target() {
        let target = MockProxmox {
            provisioning: sample_proxmox_provisioning(),
        };
        let def = deploy_backend_def(&target, "proxmox.__deploy.host-e");
        assert_eq!(def.runtime, "lxc");
        assert_eq!(def.kind, "proxmox");
        assert_eq!(def.provisioning, Some(sample_proxmox_provisioning()));

        let json = backends_json(&[deploy_backend_def(&target, "proxmox.__deploy.host-e")]);
        assert!(json.contains("\"proxmox\""));
        assert!(json.contains("\"node\":\"pve\""));
        assert!(json.contains("\"cores\":4"));
    }

    #[cfg(feature = "in-process")]
    #[test]
    fn provisioning_survives_registration_and_reaches_launch() {
        use crate::deploy_target::{
            ProvisioningConfig, TargetId, target_by_triple as lookup_target,
        };
        use std::sync::Arc;

        let def = deploy_backend_def(
            &MockProxmox {
                provisioning: sample_proxmox_provisioning(),
            },
            "proxmox.__deploy.host-e",
        );

        register_bridged(
            &def,
            Arc::new(MockProxmox {
                provisioning: sample_proxmox_provisioning(),
            }),
        );

        let id = TargetId {
            host: "host-e".into(),
            runtime: Runtime::Lxc,
            kind: TargetKind::Proxmox,
        };
        let proxy = lookup_target(&id).expect("registered target is retrievable");

        let ProvisioningConfig::Proxmox(p) =
            proxy.provisioning().expect("proxy advertises provisioning");
        assert_eq!(p.node, "pve");
        assert_eq!(p.storage, "local-lvm");
        assert_eq!(p.cores, 4);
        assert_eq!(p.memory_mb, 8192);

        let spec = WorkloadSpec::new("ct");
        let launched =
            crate::reactor::block_on(async { proxy.launch(&spec).await }).expect("launch");
        assert_eq!(launched.detail.as_deref(), Some("node=pve cores=4"));

        assert!(deploy_target::deregister_target(&id));
    }

    #[cfg(feature = "in-process")]
    fn futures_block<F: Future>(fut: F) -> F::Output {
        use std::task::{Context, Poll, Waker};
        let mut cx = Context::from_waker(Waker::noop());
        let mut fut = Box::pin(fut);
        loop {
            if let Poll::Ready(v) = fut.as_mut().poll(&mut cx) {
                return v;
            }
        }
    }
}
