use std::sync::{Arc, LazyLock, RwLock};
use utils::sync::RwLockExt;

use container_runtime::{
    AdapterError, Container, ContainerState, HostObservation, ListFilter, Liveness, RestartPolicy,
    RuntimeAdapter, RuntimeKind,
};

pub mod ffi;
pub use ffi::{InvokeThunk, link};

pub mod breaker;
#[cfg(test)]
mod fake_runtime;
pub mod hardening;
pub mod hardening_live;
pub mod hardening_policy;
pub mod reconciler;
pub mod wedge;

#[must_use]
pub fn detect_available_runtimes() -> Vec<RuntimeKind> {
    [
        (RuntimeKind::Docker, probe_docker()),
        (RuntimeKind::Lxc, on_path("pct") || on_path("lxc-ls")),
        (RuntimeKind::Podman, on_path("podman")),
        (
            RuntimeKind::Nspawn,
            on_path("machinectl") || on_path("systemd-nspawn"),
        ),
    ]
    .into_iter()
    .filter_map(|(kind, present)| present.then_some(kind))
    .collect()
}

fn probe_docker() -> bool {
    if !on_path("docker") {
        return false;
    }
    let colima = utils::path::expand_tilde("~/.colima/default/docker.sock");
    ["/var/run/docker.sock", "/run/docker.sock", colima.as_str()]
        .iter()
        .any(|socket| std::path::Path::new(socket).exists())
}

pub(crate) fn on_path(name: &str) -> bool {
    utils::path::which(name).is_some()
}

struct AdapterEntry {
    name: Option<String>,
    adapter: Arc<dyn RuntimeAdapter>,
}

static REGISTRY: LazyLock<RwLock<Vec<AdapterEntry>>> = LazyLock::new(|| RwLock::new(Vec::new()));

pub fn register_adapter(adapter: Arc<dyn RuntimeAdapter>) {
    register_entry(None, adapter);
}

fn register_entry(name: Option<String>, adapter: Arc<dyn RuntimeAdapter>) {
    let mut reg = REGISTRY.write_now();
    let kind = adapter.kind();
    if let Some(slot) = reg.iter_mut().find(|a| a.adapter.kind() == kind) {
        *slot = AdapterEntry { name, adapter };
    } else {
        reg.push(AdapterEntry { name, adapter });
    }
    drop(reg);
    LOCAL_LISTING.expire();
}

pub fn registered_adapters() -> Vec<Arc<dyn RuntimeAdapter>> {
    REGISTRY
        .read_now()
        .iter()
        .map(|e| Arc::clone(&e.adapter))
        .collect()
}

pub fn deregister_adapter(name: &str) -> bool {
    let mut reg = REGISTRY.write_now();
    let before = reg.len();
    reg.retain(|e| e.name.as_deref() != Some(name));
    let removed = before != reg.len();
    drop(reg);
    LOCAL_LISTING.expire();
    removed
}

pub fn replace_registry(adapters: Vec<Arc<dyn RuntimeAdapter>>) {
    let mut g = REGISTRY.write_now();
    *g = adapters
        .into_iter()
        .map(|adapter| AdapterEntry {
            name: None,
            adapter,
        })
        .collect();
}

pub fn reset_registry() {
    REGISTRY.write_now().clear();
    LOCAL_LISTING.expire();
}

fn builtin_adapters_for(_detected: &[RuntimeKind]) -> Vec<Arc<dyn RuntimeAdapter>> {
    Vec::new()
}

#[orca::object(
    description = "One adapter's `list()` failure, recorded alongside the successful rows from the other adapters so callers can render \"docker is down, lxc has 12 containers\" without losing either side."
)]
pub struct AdapterListError {
    #[orca(description = "Runtime name (matches [`RuntimeKind::as_str`]).")]
    pub runtime: String,
    #[orca(description = "Human-readable error message — the `Display` form of [`AdapterError`].")]
    pub message: String,
}

async fn cached_addresses(ctx: &contract::ToolCtx) -> Vec<std::net::IpAddr> {
    match ctx.service::<Arc<dyn contract::RemoteExec>>() {
        Ok(svc) => svc.host_addresses(None).await.unwrap_or_default(),
        Err(_) => Vec::new(),
    }
}

type LocalListing = (Vec<String>, Vec<Container>, Vec<AdapterListError>);

static LOCAL_LISTING: LazyLock<contract::swr::Swr<LocalListing>> = LazyLock::new(|| {
    contract::swr::Swr::new(std::time::Duration::from_secs(5)).listing_containers()
});

#[orca::object(copy, eq, description = "How a flagged port is exposed.")]
pub enum PublishExposure {
    #[orca(description = "Bound to `0.0.0.0` or `::`: every host interface.")]
    Wildcard,
    #[orca(description = "The runtime reported no bind address, so the exposure is unconfirmed.")]
    BindUnknown,
    #[orca(
        description = "Bound to an address outside the host's autodetected set: a removed interface, or one autodetect skips (container bridge, overlay)."
    )]
    AddressUnknown,
}

#[orca::object(
    eq,
    description = "One container port that is, or may be, published on every host interface."
)]
pub struct PublishFinding {
    pub exposure: PublishExposure,
    pub host: String,
    pub container_id: String,
    pub container_name: String,
    pub runtime: String,
    #[orca(optional)]
    pub host_ip: Option<String>,
    pub host_port: u16,
    pub container_port: u16,
    pub protocol: String,
}

fn exposure(host_ip: Option<&str>, current: &[std::net::IpAddr]) -> Option<PublishExposure> {
    let ip = host_ip.map(str::trim).filter(|ip| !ip.is_empty());
    let Some(ip) = ip else {
        return Some(PublishExposure::BindUnknown);
    };
    if deploy_target::publish::is_wildcard_bind(ip) {
        return Some(PublishExposure::Wildcard);
    }
    let parsed = ip
        .trim_matches(['[', ']'])
        .parse::<std::net::IpAddr>()
        .ok()?
        .to_canonical();
    let unlisted = !parsed.is_loopback()
        && !current.is_empty()
        && !current.iter().any(|c| c.to_canonical() == parsed);
    unlisted.then_some(PublishExposure::AddressUnknown)
}

fn exposed_publishes(
    containers: &[Container],
    current: &[std::net::IpAddr],
) -> Vec<PublishFinding> {
    containers
        .iter()
        .flat_map(|c| {
            c.ports.iter().filter_map(move |p| {
                Some(PublishFinding {
                    exposure: exposure(p.host_ip.as_deref(), current)?,
                    host: c.host.clone(),
                    container_id: c.id.clone(),
                    container_name: c.name.clone(),
                    runtime: c.runtime.as_str().to_owned(),
                    host_ip: p.host_ip.clone(),
                    host_port: p.host_port,
                    container_port: p.container_port,
                    protocol: p.protocol.clone(),
                })
            })
        })
        .collect()
}

pub const PUBLISH_AUDIT: &str = contract::diagnostics::audits::CONTAINER_PUBLISH;

pub async fn publish_findings(ctx: &contract::ToolCtx) -> anyhow::Result<Vec<PublishFinding>> {
    let (_, rows, _) = collect_locally().await?;
    Ok(exposed_publishes(&rows, &cached_addresses(ctx).await))
}

fn publish_audit()
-> contract::BoxFuture<'static, anyhow::Result<Vec<contract::diagnostics::Finding>>> {
    Box::pin(async {
        let ctx = contract::diagnostics::system_ctx()?;
        Ok(publish_findings(&ctx)
            .await?
            .into_iter()
            .map(|f| {
                let bind = f.host_ip.as_deref().unwrap_or("an unreported address");
                contract::diagnostics::finding(
                    PUBLISH_AUDIT,
                    format!(
                        "{}:{}:{}/{}",
                        f.host, f.container_name, f.host_port, f.protocol
                    ),
                    contract::diagnostics::Severity::Warn,
                    format!(
                        "{} on {} publishes port {}",
                        f.container_name, f.host, f.host_port
                    ),
                    format!(
                        "{:?}: {}:{} is bound to {bind}",
                        f.exposure, f.runtime, f.container_port
                    ),
                )
            })
            .collect())
    })
}

pub fn register_audit() {
    contract::diagnostics::register_audit(PUBLISH_AUDIT, publish_audit);
    hardening_live::register_audit();
    contract::topology::register_collector(Arc::new(LocalContainerClaims));
}

struct LocalContainerClaims;

const fn claim_state(state: ContainerState) -> Option<&'static str> {
    match state {
        ContainerState::Running | ContainerState::Starting | ContainerState::Stopping => {
            Some("running")
        }
        ContainerState::Paused => Some("paused"),
        ContainerState::Created | ContainerState::Exited | ContainerState::Dead => Some("stopped"),
        ContainerState::Unknown => None,
    }
}

fn claim_of(c: &Container) -> contract::TopologyClaim {
    contract::TopologyClaim {
        kind: "container".to_owned(),
        id: c.id.clone(),
        name: c.name.clone(),
        provider: c.runtime.as_str().to_owned(),
        provider_instance: "local".to_owned(),
        image: c.image.clone(),
        labels: c.labels.iter().cloned().collect(),
        state: claim_state(c.state).map(str::to_owned),
        ..contract::TopologyClaim::default()
    }
}

#[orca::async_trait::async_trait]
impl contract::topology::TopologyCollector for LocalContainerClaims {
    fn name(&self) -> &'static str {
        "containers"
    }

    async fn collect_claims(&self) -> anyhow::Result<Vec<contract::TopologyClaim>> {
        let (_, rows, _) = collect_locally().await?;
        Ok(rows.iter().map(claim_of).collect())
    }
}

async fn collect_locally() -> anyhow::Result<LocalListing> {
    let cached = LOCAL_LISTING.read("", collect_locally_live).await;
    cached
        .value
        .as_deref()
        .cloned()
        .ok_or_else(|| cached.missing("containers"))
}

async fn collect_locally_live() -> anyhow::Result<LocalListing> {
    let detected = detect_available_runtimes();

    let mut adapters = registered_adapters();
    if adapters.is_empty() {
        adapters = builtin_adapters_for(&detected);
    }

    let filter = ListFilter {
        all: true,
        labels: Vec::new(),
    };

    let mut rows: Vec<Container> = Vec::new();
    let mut errors: Vec<AdapterListError> = Vec::new();
    for adapter in adapters {
        let kind = adapter.kind();
        match adapter.list(&filter).await {
            Ok(mut got) => rows.append(&mut got),
            Err(e) => errors.push(AdapterListError {
                runtime: kind.as_str().to_owned(),
                message: e.to_string(),
            }),
        }
    }

    rows.sort_by(|a, b| a.host.cmp(&b.host).then_with(|| a.name.cmp(&b.name)));
    let runtimes = detected
        .into_iter()
        .map(|k| k.as_str().to_owned())
        .collect();
    Ok((runtimes, rows, errors))
}

#[cfg(test)]
pub(crate) mod tests {
    use crate::fake_runtime::FakeRuntime;
    use container_runtime::LogTail;

    fn published(ports: &[(&str, u16)]) -> Container {
        Container {
            id: "c1".into(),
            name: "ollama".into(),
            runtime: RuntimeKind::Docker,
            host: "node-11".into(),
            state: ContainerState::Running,
            health: contract::health::Health::Unknown,
            restart_policy: RestartPolicy::No,
            image: None,
            labels: Vec::new(),
            mounts: Vec::new(),
            ports: ports
                .iter()
                .map(|(ip, port)| container_runtime::ContainerPort {
                    host_ip: (!ip.is_empty()).then(|| ip.to_string()),
                    host_port: *port,
                    container_port: *port,
                    protocol: "tcp".into(),
                })
                .collect(),
            started_at: None,
            finished_at: None,
            restart_count: 0,
            exit_code: None,
            startup: None,
            security: container_runtime::ContainerSecurity::default(),
        }
    }

    #[test]
    fn publish_audit_separates_wildcard_from_unknown_binds() {
        let rows = [published(&[
            ("0.0.0.0", 1),
            ("::", 2),
            ("", 3),
            ("10.0.0.15", 4),
            ("127.0.0.1", 5),
        ])];
        let flagged: Vec<(u16, PublishExposure)> = exposed_publishes(&rows, &[])
            .iter()
            .map(|f| (f.host_port, f.exposure))
            .collect();
        assert_eq!(
            flagged,
            vec![
                (1, PublishExposure::Wildcard),
                (2, PublishExposure::Wildcard),
                (3, PublishExposure::BindUnknown),
            ]
        );
    }

    #[test]
    fn publish_audit_flags_binds_outside_the_hosts_known_addresses_as_unknown() {
        let rows = [published(&[
            ("10.0.0.15", 1),
            ("10.0.0.99", 2),
            ("127.0.0.1", 3),
            ("::ffff:10.0.0.15", 4),
        ])];
        let current: Vec<std::net::IpAddr> = vec!["10.0.0.15".parse().unwrap()];
        let flagged: Vec<(u16, PublishExposure)> = exposed_publishes(&rows, &current)
            .iter()
            .map(|f| (f.host_port, f.exposure))
            .collect();
        assert_eq!(flagged, vec![(2, PublishExposure::AddressUnknown)]);
        assert!(exposed_publishes(&rows, &[]).is_empty());
    }

    use super::*;

    fn sample_container(policy: RestartPolicy, labels: Vec<(&str, &str)>) -> Container {
        Container {
            id: "9c2f4a1b8e7d4c5fa1b2c3d4e5f60718".to_owned(),
            name: "sabnzbd".to_owned(),
            runtime: RuntimeKind::Docker,
            host: "charlie".to_owned(),
            state: ContainerState::Created,
            health: contract::health::Health::Unknown,
            restart_policy: policy,
            image: Some("lscr.io/linuxserver/sabnzbd:latest".to_owned()),
            labels: labels
                .into_iter()
                .map(|(k, v)| (k.to_owned(), v.to_owned()))
                .collect(),
            mounts: Vec::new(),
            ports: Vec::new(),
            started_at: None,
            finished_at: None,
            restart_count: 0,
            exit_code: None,
            startup: None,
            security: container_runtime::ContainerSecurity::default(),
        }
    }

    #[test]
    fn a_snake_case_container_from_an_older_plugin_still_decodes() {
        let c: Container = serde_json::from_str(
            r#"{"id":"abc","name":"sab","runtime":"docker","host":"charlie","state":"running",
                "restart_policy":"unless-stopped","image":null,"labels":[],"mounts":[],"ports":[],
                "started_at":"2026-10-03T00:00:00Z","finished_at":null,"restart_count":3,
                "exit_code":137,"startup":null}"#,
        )
        .unwrap();
        assert_eq!(c.restart_policy, RestartPolicy::UnlessStopped);
        assert_eq!(c.started_at.as_deref(), Some("2026-10-03T00:00:00Z"));
        assert_eq!(c.restart_count, 3);
        assert_eq!(c.exit_code, Some(137));
    }

    #[test]
    fn skip_label_overrides_unless_stopped_desire() {
        let c = sample_container(RestartPolicy::UnlessStopped, vec![("orca.skip", "true")]);
        assert!(!c.desires_running());
    }

    #[test]
    fn unless_stopped_without_skip_label_is_desired_running() {
        let c = sample_container(RestartPolicy::UnlessStopped, Vec::new());
        assert!(c.desires_running());
    }

    #[test]
    fn heal_manual_label_does_not_clear_desire() {
        let c = sample_container(RestartPolicy::UnlessStopped, vec![("orca.heal", "manual")]);
        assert!(c.desires_running());
        assert_eq!(c.label("orca.heal"), Some("manual"));
    }

    #[test]
    fn detect_available_runtimes_is_pure_probe() {
        let detected = detect_available_runtimes();
        for k in &detected {
            assert!(!k.as_str().is_empty());
        }
    }

    #[test]
    fn container_label_lookups() {
        let c = sample_container(
            RestartPolicy::No,
            vec![("orca.heal", "manual"), ("com.docker", "x")],
        );
        assert!(c.has_label("orca.heal", "manual"));
        assert!(!c.has_label("orca.heal", "auto"));
        assert!(!c.has_label("missing", "x"));
        assert_eq!(c.label("com.docker"), Some("x"));
        assert_eq!(c.label("nope"), None);
        assert!(!c.desires_running());
    }

    struct BareAdapter;

    #[orca::seam]
    impl RuntimeAdapter for BareAdapter {
        fn kind(&self) -> RuntimeKind {
            RuntimeKind::Podman
        }
        async fn list(&self, _filter: &ListFilter) -> Result<Vec<Container>, AdapterError> {
            Ok(Vec::new())
        }
        async fn inspect(&self, id: &str) -> Result<Container, AdapterError> {
            Err(AdapterError::NotFound(id.into()))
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
    }

    #[tokio::test]
    async fn trait_defaults_exec_observe_probe_wedge() {
        let a = BareAdapter;
        let err = a.exec("1", &["sh".into()], None).await.unwrap_err();
        assert!(matches!(err, AdapterError::Refused(_)));
        assert!(err.to_string().contains("exec not supported"));

        let c = sample_container(RestartPolicy::No, Vec::new());
        let obs = a.observe(&c).await;
        assert!(obs.lxc_journal_tail.is_none());
        assert!(obs.lxc_previous_state.is_none());
        assert_eq!(a.probe_liveness(&c).await, Liveness::NotApplicable);
        assert!(a.wedge_recoverer().is_none());
    }

    #[test]
    #[serial_test::serial]
    fn register_replaces_one_entry_per_kind() {
        reset_registry();
        register_adapter(Arc::new(FakeRuntime::empty(RuntimeKind::Docker)));
        register_adapter(Arc::new(FakeRuntime::empty(RuntimeKind::Docker)));
        assert_eq!(registered_adapters().len(), 1);
        register_adapter(Arc::new(FakeRuntime::empty(RuntimeKind::Lxc)));
        assert_eq!(registered_adapters().len(), 2);
        reset_registry();
        assert!(registered_adapters().is_empty());
    }

    #[test]
    #[serial_test::serial]
    fn deregister_by_name_removes_only_the_named_entry() {
        reset_registry();
        register_entry(
            Some("docker-plugin".into()),
            Arc::new(FakeRuntime::empty(RuntimeKind::Docker)),
        );
        register_adapter(Arc::new(FakeRuntime::empty(RuntimeKind::Lxc)));
        assert!(!deregister_adapter("nope"));
        assert_eq!(registered_adapters().len(), 2);
        assert!(deregister_adapter("docker-plugin"));
        let remaining = registered_adapters();
        assert_eq!(remaining.len(), 1);
        assert_eq!(remaining[0].kind(), RuntimeKind::Lxc);
        reset_registry();
    }

    #[test]
    #[serial_test::serial]
    fn replace_registry_swaps_the_whole_set() {
        reset_registry();
        register_adapter(Arc::new(FakeRuntime::empty(RuntimeKind::Docker)));
        replace_registry(vec![
            Arc::new(FakeRuntime::empty(RuntimeKind::Lxc)),
            Arc::new(FakeRuntime::empty(RuntimeKind::Podman)),
        ]);
        let kinds: Vec<_> = registered_adapters().iter().map(|a| a.kind()).collect();
        assert_eq!(kinds, vec![RuntimeKind::Lxc, RuntimeKind::Podman]);
        reset_registry();
    }
}
