use std::path::{Path, PathBuf};

use container_runtime::{ContainerMount, RuntimeKind};
pub use container_runtime::{HardeningChange, NetworkMode, PidMode};
use contract::diagnostics::{Finding, Severity, finding};
use contract::{ManualSteps, Remediation};

pub const HARDENING_AUDIT: &str = "container-hardening";
pub const HARDEN_WORKLOAD_TOOL: &str = "workloads.harden.create";
pub const MIGRATE_RUNTIME_TOOL: &str = "systems.migrate-runtime.create";

const RUNTIME_SOCKETS: [&str; 5] = [
    "/var/run/docker.sock",
    "/run/docker.sock",
    "/run/podman/podman.sock",
    "/var/run/podman/podman.sock",
    "/run/containerd/containerd.sock",
];

const MINIMAL_CAPABILITIES: [&str; 4] = ["CHOWN", "SETUID", "SETGID", "NET_BIND_SERVICE"];

#[orca::object(copy, eq, default, rename_all = "kebab-case")]
pub enum RequiredRuntime {
    #[default]
    RootlessPodman,
}

#[orca::object(copy, eq, rename_all = "kebab-case")]
pub enum Allowance {
    HostNetwork,
    HostPid,
    RootUser,
}

#[orca::object(eq)]
pub struct Justification {
    pub workload: String,
    pub allowance: Allowance,
    pub reason: String,
}

#[orca::object(eq, default)]
pub struct HardeningPolicy {
    #[orca(default)]
    pub required_runtime: RequiredRuntime,
    #[orca(default)]
    pub extra_capabilities: Vec<String>,
    #[orca(default)]
    pub writable_host_paths: Vec<PathBuf>,
    #[orca(default)]
    pub justifications: Vec<Justification>,
}

impl HardeningPolicy {
    fn justified(&self, workload: &str, allowance: Allowance) -> bool {
        self.justifications.iter().any(|j| {
            j.workload == workload && j.allowance == allowance && !j.reason.trim().is_empty()
        })
    }

    fn capability_allowed(&self, cap: &str) -> bool {
        let cap = normalize_capability(cap);
        MINIMAL_CAPABILITIES.contains(&cap.as_str())
            || self
                .extra_capabilities
                .iter()
                .any(|c| normalize_capability(c) == cap)
    }

    fn writable_path_allowed(&self, source: &Path) -> bool {
        self.writable_host_paths
            .iter()
            .any(|p| source.starts_with(p))
    }
}

fn normalize_capability(cap: &str) -> String {
    let cap = cap.trim().to_ascii_uppercase();
    cap.strip_prefix("CAP_")
        .map_or_else(|| cap.clone(), str::to_owned)
}

#[orca::object(args, copy, eq, default, rename_all = "lowercase")]
pub enum ScopeLevel {
    #[default]
    Fleet,
    Class,
    Member,
}

#[orca::object(eq)]
pub struct ScopedHardeningPolicy {
    pub level: ScopeLevel,
    #[orca(optional)]
    pub name: Option<String>,
    pub policy: HardeningPolicy,
}

#[must_use]
pub fn effective_policy(
    declared: &[ScopedHardeningPolicy],
    member: &str,
    class: Option<&str>,
) -> HardeningPolicy {
    let matches = |level: ScopeLevel, name: Option<&str>| {
        declared
            .iter()
            .find(|d| d.level == level && d.name.as_deref() == name)
    };
    matches(ScopeLevel::Member, Some(member))
        .or_else(|| class.and_then(|c| matches(ScopeLevel::Class, Some(c))))
        .or_else(|| matches(ScopeLevel::Fleet, None))
        .map(|d| d.policy.clone())
        .unwrap_or_default()
}

#[orca::object(copy, eq, default, rename_all = "kebab-case")]
pub enum WorkloadRole {
    #[default]
    Service,
    #[orca(description = "Runs CI jobs, which execute untrusted code.")]
    CiRunner,
}

#[orca::object(copy, eq, default, rename_all = "lowercase")]
pub enum WorkloadSourceKind {
    Compose,
    Quadlet,
    #[default]
    Unmanaged,
}

#[orca::object(
    eq,
    description = "One workload's security-relevant runtime settings, as a runtime adapter inspects them."
)]
pub struct WorkloadProfile {
    #[orca(description = "The container id; `workloads.harden` addresses the workload by it.")]
    pub id: String,
    pub system: String,
    pub workload: String,
    pub runtime: RuntimeKind,
    pub rootless: bool,
    #[orca(default)]
    pub privileged: bool,
    #[orca(
        optional,
        description = "Configured user; absent means the image default, treated as root."
    )]
    pub user: Option<String>,
    #[orca(default)]
    pub network: NetworkMode,
    #[orca(default)]
    pub pid: PidMode,
    #[orca(default)]
    pub cap_add: Vec<String>,
    #[orca(default)]
    pub mounts: Vec<ContainerMount>,
    #[orca(default)]
    pub source: WorkloadSourceKind,
    #[orca(optional)]
    pub source_path: Option<PathBuf>,
    #[orca(default)]
    pub role: WorkloadRole,
}

impl WorkloadProfile {
    fn runs_as_root(&self) -> bool {
        self.user.as_deref().map(str::trim).is_none_or(|u| {
            u.is_empty() || u == "root" || u == "0" || u.starts_with("0:") || u.starts_with("root:")
        })
    }

    #[must_use]
    pub fn has_socket_mount(&self) -> bool {
        self.socket_mounts().next().is_some()
    }

    fn socket_mounts(&self) -> impl Iterator<Item = &ContainerMount> {
        self.mounts
            .iter()
            .filter(|m| RUNTIME_SOCKETS.iter().any(|s| m.source == Path::new(s)))
    }
}

#[orca::object(
    eq,
    description = "A container daemon on one system and whether it runs as root."
)]
pub struct RuntimeDaemon {
    #[orca(
        default,
        description = "The mesh id of the system; `systems.migrate-runtime` addresses it by this."
    )]
    pub system_id: String,
    pub system: String,
    pub runtime: RuntimeKind,
    pub runs_as_root: bool,
}

#[orca::object(
    default,
    eq,
    description = "Every workload and daemon across the fleet, gathered through the runtime adapters."
)]
pub struct WorkloadInventory {
    #[orca(default)]
    pub workloads: Vec<WorkloadProfile>,
    #[orca(default)]
    pub daemons: Vec<RuntimeDaemon>,
}

#[orca::object(copy, eq, rename_all = "kebab-case")]
pub enum Violation {
    RootfulRuntime,
    RuntimeSocketMount,
    Privileged,
    HostNetwork,
    HostPid,
    RootUser,
    ExtraCapability,
    WritableHostMount,
    RootDaemon,
}

impl Violation {
    pub const ALL: [Self; 9] = [
        Self::RootfulRuntime,
        Self::RuntimeSocketMount,
        Self::Privileged,
        Self::HostNetwork,
        Self::HostPid,
        Self::RootUser,
        Self::ExtraCapability,
        Self::WritableHostMount,
        Self::RootDaemon,
    ];

    #[must_use]
    pub const fn kind(self) -> &'static str {
        match self {
            Self::RootfulRuntime => "rootful-runtime",
            Self::RuntimeSocketMount => "runtime-socket-mount",
            Self::Privileged => "privileged",
            Self::HostNetwork => "host-network",
            Self::HostPid => "host-pid",
            Self::RootUser => "root-user",
            Self::ExtraCapability => "extra-capability",
            Self::WritableHostMount => "writable-host-mount",
            Self::RootDaemon => "root-daemon",
        }
    }

    const fn severity(self) -> Severity {
        match self {
            Self::RuntimeSocketMount | Self::Privileged | Self::RootDaemon => Severity::Crit,
            Self::RootfulRuntime
            | Self::HostNetwork
            | Self::HostPid
            | Self::RootUser
            | Self::ExtraCapability
            | Self::WritableHostMount => Severity::Warn,
        }
    }
}

#[orca::object(
    args,
    eq,
    no_default,
    description = "One hardening change to a workload; planned with `dryRun: true`, applied only on approval."
)]
pub struct HardenWorkloadArgs {
    #[arg(long, value_enum)]
    pub change: HardeningChange,
    #[arg(long)]
    #[orca(
        optional,
        description = "The socket, capability or mount source the change applies to."
    )]
    pub target: Option<String>,
    #[arg(long)]
    #[orca(
        optional,
        description = "The compose file or quadlet the workload is declared in."
    )]
    pub source_path: Option<PathBuf>,
}

#[orca::object(
    args,
    copy,
    eq,
    no_default,
    description = "The rootful engine to migrate off; planned with `dryRun: true`, applied per host only on approval."
)]
pub struct MigrateRuntimeArgs {
    #[arg(long, value_parser = contract::api::parse_json::<RuntimeKind>)]
    pub runtime: RuntimeKind,
}

#[orca::object(copy, eq, rename_all = "kebab-case")]
pub enum MigrationStepKind {
    Inventory,
    ConvertWorkload,
    StopRootDaemon,
}

#[orca::object(eq)]
pub struct RuntimeMigrationStep {
    pub kind: MigrationStepKind,
    #[orca(optional)]
    pub workload: Option<String>,
}

#[orca::object(
    eq,
    description = "Ordered migration of one system to rootless podman; approved per host."
)]
pub struct RuntimeMigrationPlan {
    pub system: String,
    pub from: RuntimeKind,
    pub steps: Vec<RuntimeMigrationStep>,
}

#[must_use]
pub fn migration_plan(
    daemon: &RuntimeDaemon,
    inventory: &WorkloadInventory,
) -> RuntimeMigrationPlan {
    let mut steps = vec![RuntimeMigrationStep {
        kind: MigrationStepKind::Inventory,
        workload: None,
    }];
    let mut names: Vec<&str> = inventory
        .workloads
        .iter()
        .filter(|w| w.system == daemon.system && w.runtime == daemon.runtime)
        .map(|w| w.workload.as_str())
        .collect();
    names.sort_unstable();
    names.dedup();
    steps.extend(names.into_iter().map(|w| RuntimeMigrationStep {
        kind: MigrationStepKind::ConvertWorkload,
        workload: Some(w.to_owned()),
    }));
    steps.push(RuntimeMigrationStep {
        kind: MigrationStepKind::StopRootDaemon,
        workload: None,
    });
    RuntimeMigrationPlan {
        system: daemon.system.clone(),
        from: daemon.runtime,
        steps,
    }
}

fn automatic(tool: &str, id: &str, body: &impl serde::Serialize) -> Remediation {
    let mut args = serde_json::to_value(body).unwrap_or_default();
    if let Some(fields) = args.as_object_mut() {
        fields.insert("id".to_owned(), id.into());
    }
    Remediation::Automatic {
        tool: tool.to_owned(),
        args: args.into(),
    }
}

struct Hit {
    violation: Violation,
    target: Option<String>,
    change: HardeningChange,
    cause: String,
}

impl Hit {
    const fn new(
        violation: Violation,
        target: Option<String>,
        change: HardeningChange,
        cause: String,
    ) -> Self {
        Self {
            violation,
            target,
            change,
            cause,
        }
    }
}

fn workload_hits(w: &WorkloadProfile, policy: &HardeningPolicy) -> Vec<Hit> {
    [
        runtime_hits(w, policy),
        unjustified_hits(w, policy),
        mount_hits(w, policy),
    ]
    .into_iter()
    .flatten()
    .collect()
}

fn runtime_hits(w: &WorkloadProfile, policy: &HardeningPolicy) -> Vec<Hit> {
    let mut hits = Vec::new();
    let RequiredRuntime::RootlessPodman = policy.required_runtime;
    if w.runtime != RuntimeKind::Podman || !w.rootless {
        hits.push(Hit::new(
            Violation::RootfulRuntime,
            None,
            HardeningChange::ConvertToRootlessPodman,
            format!(
                "runs on {} (rootless: {}); rootless podman is required",
                w.runtime.as_str(),
                w.rootless
            ),
        ));
    }
    hits.extend(w.socket_mounts().map(|m| {
        let path = m.source.display().to_string();
        let cause = format!("mounts the runtime socket {path}");
        Hit::new(
            Violation::RuntimeSocketMount,
            Some(path),
            HardeningChange::DropSocketMount,
            cause,
        )
    }));
    if w.privileged {
        hits.push(Hit::new(
            Violation::Privileged,
            None,
            HardeningChange::DropPrivileged,
            "runs privileged".to_owned(),
        ));
    }
    hits
}

fn unjustified_hits(w: &WorkloadProfile, policy: &HardeningPolicy) -> Vec<Hit> {
    let checks = [
        (
            w.network == NetworkMode::Host,
            Allowance::HostNetwork,
            Violation::HostNetwork,
            HardeningChange::DropHostNetwork,
            "uses the host network",
        ),
        (
            w.pid == PidMode::Host,
            Allowance::HostPid,
            Violation::HostPid,
            HardeningChange::DropHostPid,
            "shares the host pid namespace",
        ),
        (
            w.runs_as_root(),
            Allowance::RootUser,
            Violation::RootUser,
            HardeningChange::SetNonRootUser,
            "runs as root",
        ),
    ];
    checks
        .into_iter()
        .filter(|(present, allowance, ..)| *present && !policy.justified(&w.workload, *allowance))
        .map(|(_, _, violation, change, cause)| {
            Hit::new(
                violation,
                None,
                change,
                format!("{cause} without a declared justification"),
            )
        })
        .collect()
}

fn mount_hits(w: &WorkloadProfile, policy: &HardeningPolicy) -> Vec<Hit> {
    let caps = w
        .cap_add
        .iter()
        .filter(|c| !policy.capability_allowed(c))
        .map(|cap| {
            let cap = normalize_capability(cap);
            let cause = format!("adds capability {cap} outside the allowed set");
            Hit::new(
                Violation::ExtraCapability,
                Some(cap),
                HardeningChange::DropCapability,
                cause,
            )
        });
    let sockets: Vec<&Path> = w.socket_mounts().map(|m| m.source.as_path()).collect();
    let writable = w
        .mounts
        .iter()
        .filter(|m| m.source_class.is_host_path())
        .filter(|m| !m.read_only && !sockets.contains(&m.source.as_path()))
        .filter(|m| !policy.writable_path_allowed(&m.source))
        .map(|m| {
            let path = m.source.display().to_string();
            let cause = format!("mounts {path} writable outside the declared paths");
            Hit::new(
                Violation::WritableHostMount,
                Some(path),
                HardeningChange::MakeMountReadOnly,
                cause,
            )
        });
    caps.chain(writable).collect()
}

fn workload_finding(w: &WorkloadProfile, hit: Hit) -> Finding {
    let subject = hit.target.as_ref().map_or_else(
        || format!("{}/{}", w.system, w.workload),
        |t| format!("{}/{}:{t}", w.system, w.workload),
    );
    let args = HardenWorkloadArgs {
        change: hit.change,
        target: hit.target,
        source_path: w.source_path.clone(),
    };
    finding(
        hit.violation.kind(),
        subject,
        hit.violation.severity(),
        format!("{} on {} {}", w.workload, w.system, hit.cause),
        format!("source: {:?}", w.source),
    )
    .fix(automatic(HARDEN_WORKLOAD_TOOL, &w.id, &args))
}

fn daemon_finding(d: &RuntimeDaemon, inventory: &WorkloadInventory) -> Finding {
    let plan = migration_plan(d, inventory);
    let manual = plan.steps.iter().fold(
        ManualSteps::new("Migrating a system's runtime is approved per host."),
        |m, s| match (s.kind, &s.workload) {
            (MigrationStepKind::Inventory, _) => m.step(
                "Inventory workloads",
                "Record every workload on the root daemon.",
            ),
            (MigrationStepKind::ConvertWorkload, Some(w)) => m.step(
                format!("Convert {w}"),
                "Rewrite as a rootless podman quadlet and start it.",
            ),
            (MigrationStepKind::ConvertWorkload, None) => m,
            (MigrationStepKind::StopRootDaemon, _) => m.step(
                "Stop the root daemon",
                "Disable the rootful daemon once every workload runs rootless.",
            ),
        },
    );
    finding(
        Violation::RootDaemon.kind(),
        d.system.clone(),
        Violation::RootDaemon.severity(),
        format!("{} daemon on {} runs as root", d.runtime.as_str(), d.system),
        format!(
            "{} workloads to convert",
            plan.steps.len().saturating_sub(2)
        ),
    )
    .fix(automatic(
        MIGRATE_RUNTIME_TOOL,
        &d.system_id,
        &MigrateRuntimeArgs { runtime: d.runtime },
    ))
    .fix(Remediation::Manual(manual.on(d.system.clone(), "root")))
}

pub fn audit(
    inventory: &WorkloadInventory,
    policy_for: impl Fn(&str) -> HardeningPolicy,
) -> Vec<Finding> {
    let workloads = inventory.workloads.iter().flat_map(|w| {
        let policy = policy_for(&w.system);
        workload_hits(w, &policy)
            .into_iter()
            .map(move |h| workload_finding(w, h))
    });
    let daemons = inventory
        .daemons
        .iter()
        .filter(|d| d.runs_as_root)
        .map(|d| daemon_finding(d, inventory));
    workloads.chain(daemons).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rootless(system: &str, workload: &str) -> WorkloadProfile {
        WorkloadProfile {
            id: format!("{system}-{workload}"),
            system: system.into(),
            workload: workload.into(),
            runtime: RuntimeKind::Podman,
            rootless: true,
            privileged: false,
            user: Some("1000:1000".into()),
            network: NetworkMode::Bridge,
            pid: PidMode::Private,
            cap_add: Vec::new(),
            mounts: Vec::new(),
            source: WorkloadSourceKind::Quadlet,
            source_path: None,
            role: WorkloadRole::Service,
        }
    }

    fn mount(source: &str, read_only: bool) -> ContainerMount {
        ContainerMount {
            source: source.into(),
            target: "/data".into(),
            read_only,
            source_class: container_runtime::MountSourceClass::Bind,
        }
    }

    fn kinds(findings: &[Finding]) -> Vec<&str> {
        findings.iter().map(|f| f.kind.0.as_str()).collect()
    }

    #[test]
    fn a_hardened_rootless_workload_raises_nothing() {
        let inv = WorkloadInventory {
            workloads: vec![rootless("loki", "vault")],
            daemons: vec![RuntimeDaemon {
                system_id: "loki-id".into(),
                system: "loki".into(),
                runtime: RuntimeKind::Podman,
                runs_as_root: false,
            }],
        };
        assert!(audit(&inv, |_| HardeningPolicy::default()).is_empty());
    }

    #[test]
    fn every_violation_raises_its_own_kind_with_a_plan() {
        let mut w = rootless("baldur", "portainer");
        w.runtime = RuntimeKind::Docker;
        w.rootless = false;
        w.privileged = true;
        w.user = None;
        w.network = NetworkMode::Host;
        w.pid = PidMode::Host;
        w.cap_add = vec!["cap_chown".into(), "SYS_ADMIN".into()];
        w.mounts = vec![mount("/var/run/docker.sock", false), mount("/etc", false)];
        let inv = WorkloadInventory {
            workloads: vec![w],
            daemons: Vec::new(),
        };
        let found = audit(&inv, |_| HardeningPolicy::default());
        assert_eq!(
            kinds(&found),
            [
                "rootful-runtime",
                "runtime-socket-mount",
                "privileged",
                "host-network",
                "host-pid",
                "root-user",
                "extra-capability",
                "writable-host-mount",
            ]
        );
        assert!(found.iter().all(|f| matches!(
            f.remediation.as_slice(),
            [Remediation::Automatic { tool, .. }] if tool == HARDEN_WORKLOAD_TOOL
        )));
        assert_eq!(found[1].subject, "baldur/portainer:/var/run/docker.sock");
        assert_eq!(found[6].subject, "baldur/portainer:SYS_ADMIN");
    }

    #[test]
    fn declared_justifications_and_paths_clear_their_violations() {
        let mut w = rootless("freyr", "homeassistant");
        w.network = NetworkMode::Host;
        w.user = Some("root".into());
        w.cap_add = vec!["NET_RAW".into()];
        w.mounts = vec![mount("/srv/ha/config", false)];
        let policy = HardeningPolicy {
            required_runtime: RequiredRuntime::RootlessPodman,
            extra_capabilities: vec!["CAP_NET_RAW".into()],
            writable_host_paths: vec!["/srv/ha".into()],
            justifications: vec![
                Justification {
                    workload: "homeassistant".into(),
                    allowance: Allowance::HostNetwork,
                    reason: "mDNS discovery".into(),
                },
                Justification {
                    workload: "homeassistant".into(),
                    allowance: Allowance::RootUser,
                    reason: " ".into(),
                },
            ],
        };
        let inv = WorkloadInventory {
            workloads: vec![w],
            daemons: Vec::new(),
        };
        assert_eq!(kinds(&audit(&inv, |_| policy.clone())), ["root-user"]);
    }

    #[test]
    fn a_root_daemon_gets_an_ordered_migration_plan() {
        let mut a = rootless("baldur", "sonarr");
        a.runtime = RuntimeKind::Docker;
        a.rootless = false;
        let mut b = a.clone();
        b.workload = "radarr".into();
        let daemon = RuntimeDaemon {
            system_id: "baldur-id".into(),
            system: "baldur".into(),
            runtime: RuntimeKind::Docker,
            runs_as_root: true,
        };
        let inv = WorkloadInventory {
            workloads: vec![a, b, rootless("loki", "vault")],
            daemons: vec![daemon.clone()],
        };
        let plan = migration_plan(&daemon, &inv);
        let order: Vec<(MigrationStepKind, Option<&str>)> = plan
            .steps
            .iter()
            .map(|s| (s.kind, s.workload.as_deref()))
            .collect();
        assert_eq!(
            order,
            [
                (MigrationStepKind::Inventory, None),
                (MigrationStepKind::ConvertWorkload, Some("radarr")),
                (MigrationStepKind::ConvertWorkload, Some("sonarr")),
                (MigrationStepKind::StopRootDaemon, None),
            ]
        );
        let found = audit(&inv, |_| HardeningPolicy::default());
        let root = found.iter().find(|f| f.kind.0 == "root-daemon").unwrap();
        assert_eq!(root.subject, "baldur");
        assert_eq!(root.severity, Severity::Crit);
        assert!(matches!(
            root.remediation.as_slice(),
            [Remediation::Automatic { tool, .. }, Remediation::Manual(m)]
                if tool == MIGRATE_RUNTIME_TOOL && m.steps.len() == 4
        ));
    }

    #[test]
    fn member_beats_class_beats_fleet() {
        let with_cap = |cap: &str| HardeningPolicy {
            extra_capabilities: vec![cap.into()],
            ..HardeningPolicy::default()
        };
        let declared = vec![
            ScopedHardeningPolicy {
                level: ScopeLevel::Fleet,
                name: None,
                policy: with_cap("A"),
            },
            ScopedHardeningPolicy {
                level: ScopeLevel::Class,
                name: Some("hypervisor".into()),
                policy: with_cap("B"),
            },
            ScopedHardeningPolicy {
                level: ScopeLevel::Member,
                name: Some("thor".into()),
                policy: with_cap("C"),
            },
        ];
        assert_eq!(
            effective_policy(&declared, "thor", Some("hypervisor")),
            with_cap("C")
        );
        assert_eq!(
            effective_policy(&declared, "frigg", Some("hypervisor")),
            with_cap("B")
        );
        assert_eq!(effective_policy(&declared, "loki", None), with_cap("A"));
        assert_eq!(
            effective_policy(&[], "loki", None),
            HardeningPolicy::default()
        );
    }
}
