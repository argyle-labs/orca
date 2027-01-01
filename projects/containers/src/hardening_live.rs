use std::path::PathBuf;
use std::sync::Arc;

use container_runtime::{
    AdapterError, Container, DaemonSecurity, ListFilter, PidMode, RuntimeAdapter, RuntimeKind,
};
use contract::BoxFuture;
use contract::diagnostics::Finding;

use crate::hardening::{
    HARDENING_AUDIT, RuntimeDaemon, WorkloadInventory, WorkloadProfile, WorkloadSourceKind, audit,
    effective_policy,
};
use crate::hardening_policy::declared_policies;

const COMPOSE_PROJECT: &str = "com.docker.compose.project";
const COMPOSE_FILES: &str = "com.docker.compose.project.config_files";
const QUADLET_UNIT: &str = "PODMAN_SYSTEMD_UNIT";
const ROLE_LABEL: &str = "orca.role";
const CI_RUNNER_ROLE: &str = "ci-runner";
const CI_RUNNER_IMAGES: [&str; 3] = ["act_runner", "actions-runner", "gitlab-runner"];

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LiveInventory {
    pub inventory: WorkloadInventory,
    pub unverified: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostIdentity {
    pub system_id: String,
    pub hostname: String,
}

impl HostIdentity {
    #[must_use]
    pub fn local() -> Self {
        Self {
            system_id: system::host_identity::machine_id().to_owned(),
            hostname: container_runtime::local_hostname().to_owned(),
        }
    }
}

fn source_of(c: &Container) -> (WorkloadSourceKind, Option<PathBuf>) {
    if c.label(COMPOSE_PROJECT).is_some() {
        let file = c
            .label(COMPOSE_FILES)
            .and_then(|f| f.split(',').next())
            .map(PathBuf::from);
        return (WorkloadSourceKind::Compose, file);
    }
    if let Some(unit) = c.label(QUADLET_UNIT) {
        let quadlet = unit.strip_suffix(".service").unwrap_or(unit);
        return (
            WorkloadSourceKind::Quadlet,
            Some(PathBuf::from(format!("{quadlet}.container"))),
        );
    }
    (WorkloadSourceKind::Unmanaged, None)
}

fn is_ci_runner(c: &Container) -> bool {
    c.has_label(ROLE_LABEL, CI_RUNNER_ROLE)
        || c
            .image
            .as_deref()
            .is_some_and(|image| CI_RUNNER_IMAGES.iter().any(|r| image.contains(r)))
}

#[must_use]
pub fn profile_of(host: &HostIdentity, c: &Container, daemon: &DaemonSecurity) -> WorkloadProfile {
    let (source, source_path) = source_of(c);
    WorkloadProfile {
        id: c.id.clone(),
        system: if c.host.is_empty() {
            host.hostname.clone()
        } else {
            c.host.clone()
        },
        workload: c.name.clone(),
        runtime: c.runtime,
        rootless: daemon.rootless,
        privileged: c.security.privileged,
        user: c.security.user.clone(),
        network: c.security.network_mode,
        host_pid: c.security.pid_mode == PidMode::Host,
        cap_add: c.security.cap_add.clone(),
        mounts: c.mounts.clone(),
        source,
        source_path,
        ci_runner: is_ci_runner(c),
    }
}

fn daemon_of(host: &HostIdentity, runtime: RuntimeKind, daemon: &DaemonSecurity) -> RuntimeDaemon {
    RuntimeDaemon {
        system_id: host.system_id.clone(),
        system: host.hostname.clone(),
        runtime,
        runs_as_root: !daemon.rootless,
    }
}

fn container_engine(kind: RuntimeKind) -> bool {
    matches!(kind, RuntimeKind::Docker | RuntimeKind::Podman)
}

pub async fn collect(host: &HostIdentity, adapters: &[Arc<dyn RuntimeAdapter>]) -> LiveInventory {
    let mut live = LiveInventory::default();
    let filter = ListFilter {
        all: true,
        labels: Vec::new(),
    };
    for adapter in adapters.iter().filter(|a| container_engine(a.kind())) {
        let kind = adapter.kind();
        let daemon = match adapter.daemon_security().await {
            Ok(daemon) => {
                live.inventory.daemons.push(daemon_of(host, kind, &daemon));
                daemon
            }
            Err(e) => {
                live.unverified.push(unverified(kind, &e));
                DaemonSecurity::default()
            }
        };
        match adapter.list(&filter).await {
            Ok(rows) => live
                .inventory
                .workloads
                .extend(rows.iter().map(|c| profile_of(host, c, &daemon))),
            Err(e) => live.unverified.push(format!("{} containers unlisted: {e}", kind.as_str())),
        }
    }
    live
}

fn unverified(kind: RuntimeKind, e: &AdapterError) -> String {
    format!("{} daemon user unknown: {e}", kind.as_str())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Verdict {
    pub isolated: bool,
    pub detail: String,
}

#[must_use]
pub fn verdict(live: &LiveInventory) -> Verdict {
    let inv = &live.inventory;
    let mut reasons: Vec<String> = live.unverified.clone();
    reasons.extend(
        inv.daemons
            .iter()
            .filter(|d| d.runs_as_root)
            .map(|d| format!("{} daemon runs as root", d.runtime.as_str())),
    );
    for w in &inv.workloads {
        if w.privileged {
            reasons.push(format!("{} runs privileged", w.workload));
        }
        if w.has_socket_mount() {
            reasons.push(format!("{} mounts a runtime socket", w.workload));
        }
        if w.ci_runner {
            reasons.push(format!("{} is a CI runner", w.workload));
        }
    }
    if reasons.is_empty() {
        return Verdict {
            isolated: true,
            detail: "no rootful daemon, runtime socket mount, privileged workload or CI runner"
                .to_owned(),
        };
    }
    Verdict {
        isolated: false,
        detail: reasons.join("; "),
    }
}

pub fn attest(host: &HostIdentity, live: &LiveInventory) -> anyhow::Result<Verdict> {
    let v = verdict(live);
    secrets::holders::attest(&host.system_id, v.isolated, &v.detail)?;
    Ok(v)
}

pub async fn run(host: &HostIdentity, adapters: &[Arc<dyn RuntimeAdapter>]) -> anyhow::Result<Vec<Finding>> {
    let live = collect(host, adapters).await;
    let declared = declared_policies()?;
    let findings = audit(&live.inventory, |system| effective_policy(&declared, system, None));
    attest(host, &live)?;
    Ok(findings)
}

fn hardening_audit() -> BoxFuture<'static, anyhow::Result<Vec<Finding>>> {
    Box::pin(async { run(&HostIdentity::local(), &crate::registered_adapters()).await })
}

pub fn register_audit() {
    contract::diagnostics::register_audit(HARDENING_AUDIT, hardening_audit);
}

#[cfg(test)]
mod tests {
    use super::*;
    use container_runtime::{
        ContainerMount, ContainerSecurity, ContainerState, HardenOutcome, HardenRequest, LogTail,
        MountSourceClass, NetworkMode, RestartPolicy,
    };

    struct Injected {
        kind: RuntimeKind,
        daemon: Option<DaemonSecurity>,
        rows: Vec<Container>,
    }

    #[orca::seam]
    impl RuntimeAdapter for Injected {
        fn kind(&self) -> RuntimeKind {
            self.kind
        }
        async fn list(&self, _filter: &ListFilter) -> Result<Vec<Container>, AdapterError> {
            Ok(self.rows.clone())
        }
        async fn inspect(&self, id: &str) -> Result<Container, AdapterError> {
            Err(AdapterError::NotFound(id.to_owned()))
        }
        async fn start(&self, _id: &str) -> Result<(), AdapterError> {
            Ok(())
        }
        async fn stop(&self, _id: &str) -> Result<(), AdapterError> {
            Ok(())
        }
        async fn restart(&self, _id: &str) -> Result<(), AdapterError> {
            Ok(())
        }
        async fn logs(&self, _id: &str, _tail: LogTail) -> Result<String, AdapterError> {
            Ok(String::new())
        }
        async fn daemon_security(&self) -> Result<DaemonSecurity, AdapterError> {
            self.daemon
                .clone()
                .ok_or_else(|| AdapterError::Refused("unknown".into()))
        }
        async fn harden(&self, _req: &HardenRequest) -> Result<HardenOutcome, AdapterError> {
            Ok(HardenOutcome::default())
        }
    }

    fn host() -> HostIdentity {
        HostIdentity {
            system_id: "id-loki".into(),
            hostname: "loki".into(),
        }
    }

    fn container(name: &str, security: ContainerSecurity, mounts: Vec<ContainerMount>) -> Container {
        Container {
            id: format!("c-{name}"),
            name: name.into(),
            runtime: RuntimeKind::Podman,
            host: String::new(),
            state: ContainerState::Running,
            health: contract::health::Health::Unknown,
            restart_policy: RestartPolicy::Always,
            image: Some("docker.io/library/app:1".into()),
            labels: vec![(QUADLET_UNIT.into(), format!("{name}.service"))],
            mounts,
            ports: Vec::new(),
            started_at: None,
            finished_at: None,
            restart_count: 0,
            exit_code: None,
            startup: None,
            security,
        }
    }

    fn hardened() -> ContainerSecurity {
        ContainerSecurity {
            user: Some("1000:1000".into()),
            ..ContainerSecurity::default()
        }
    }

    fn rootless() -> Option<DaemonSecurity> {
        Some(DaemonSecurity {
            rootless: true,
            user: Some("podman".into()),
        })
    }

    fn adapters(list: Vec<Injected>) -> Vec<Arc<dyn RuntimeAdapter>> {
        list.into_iter()
            .map(|a| Arc::new(a) as Arc<dyn RuntimeAdapter>)
            .collect()
    }

    #[tokio::test]
    async fn the_collector_builds_profiles_and_daemons_from_inspect_fields() {
        let security = ContainerSecurity {
            privileged: true,
            user: None,
            cap_add: vec!["SYS_ADMIN".into()],
            network_mode: NetworkMode::Host,
            pid_mode: PidMode::Host,
        };
        let sock = ContainerMount {
            source: "/run/podman/podman.sock".into(),
            target: "/var/run/docker.sock".into(),
            read_only: false,
            source_class: MountSourceClass::Bind,
        };
        let live = collect(
            &host(),
            &adapters(vec![Injected {
                kind: RuntimeKind::Podman,
                daemon: rootless(),
                rows: vec![container("portainer", security, vec![sock])],
            }]),
        )
        .await;
        assert!(live.unverified.is_empty());
        let w = &live.inventory.workloads[0];
        assert_eq!((w.id.as_str(), w.system.as_str()), ("c-portainer", "loki"));
        assert!(w.rootless && w.privileged && w.host_pid);
        assert_eq!(w.network, NetworkMode::Host);
        assert_eq!(w.source, WorkloadSourceKind::Quadlet);
        assert_eq!(w.source_path, Some(PathBuf::from("portainer.container")));
        assert_eq!(live.inventory.daemons[0].system_id, "id-loki");
        assert!(!live.inventory.daemons[0].runs_as_root);
        let v = verdict(&live);
        assert!(!v.isolated);
        assert!(v.detail.contains("privileged") && v.detail.contains("runtime socket"), "{}", v.detail);
    }

    #[tokio::test]
    async fn a_clean_rootless_host_is_isolated_and_an_unknown_daemon_is_not() {
        let clean = collect(
            &host(),
            &adapters(vec![Injected {
                kind: RuntimeKind::Podman,
                daemon: rootless(),
                rows: vec![container("vault", hardened(), Vec::new())],
            }]),
        )
        .await;
        assert!(verdict(&clean).isolated);

        let unknown = collect(
            &host(),
            &adapters(vec![Injected {
                kind: RuntimeKind::Docker,
                daemon: None,
                rows: Vec::new(),
            }]),
        )
        .await;
        let v = verdict(&unknown);
        assert!(!v.isolated && v.detail.contains("daemon user unknown"), "{}", v.detail);
    }

    #[tokio::test]
    async fn a_root_daemon_or_ci_runner_blocks_isolation() {
        let mut runner = container("runner", hardened(), Vec::new());
        runner.image = Some("gitea/act_runner:0.2".into());
        let live = collect(
            &host(),
            &adapters(vec![
                Injected {
                    kind: RuntimeKind::Docker,
                    daemon: Some(DaemonSecurity {
                        rootless: false,
                        user: Some("root".into()),
                    }),
                    rows: Vec::new(),
                },
                Injected {
                    kind: RuntimeKind::Podman,
                    daemon: rootless(),
                    rows: vec![runner],
                },
            ]),
        )
        .await;
        let v = verdict(&live);
        assert!(!v.isolated);
        assert!(v.detail.contains("docker daemon runs as root") && v.detail.contains("CI runner"), "{}", v.detail);
    }

    #[test]
    fn lxc_adapters_are_not_container_engines() {
        assert!(!container_engine(RuntimeKind::Lxc));
        assert!(container_engine(RuntimeKind::Docker));
    }

    fn in_db(test: impl FnOnce()) {
        db::consistent::testing::solo();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("orca.db");
        drop(db::open_unencrypted(&path).unwrap());
        db::with_thread_db_path(&path, test);
    }

    #[test]
    fn each_audit_writes_the_holder_attestation_for_its_system() {
        in_db(|| {
            let mut live = LiveInventory::default();
            live.inventory.daemons.push(RuntimeDaemon {
                system_id: "id-loki".into(),
                system: "loki".into(),
                runtime: RuntimeKind::Podman,
                runs_as_root: false,
            });
            attest(&host(), &live).unwrap();
            assert!(secrets::holders::ensure_eligible("id-loki").is_ok());
            live.unverified.push("docker daemon user unknown".into());
            attest(&host(), &live).unwrap();
            assert!(secrets::holders::ensure_eligible("id-loki").is_err());
        });
    }
}
