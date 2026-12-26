use std::path::Path;
use std::sync::{Arc, LazyLock, PoisonError, RwLock};

use anyhow::Result;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::plan::PlannedChange;
use crate::security::Severity;

const DOCKER_SOCKET: &str = "/var/run/docker.sock";
const BACKUPS_ROOT: &str = "/mnt/backups";

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct MountFact {
    pub source: String,
    pub target: String,
    pub read_only: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct DockerDaemonFacts {
    #[schemars(description = "Hardening settings the daemon has turned on.")]
    pub hardened: Vec<DaemonSetting>,
    pub insecure_registries: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum DaemonSetting {
    UsernsRemap,
    NoNewPrivileges,
    LiveRestore,
    #[schemars(description = "`icc: false`: no inter-container traffic on the default bridge.")]
    IccDisabled,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct DockerContainerFacts {
    pub name: String,
    pub privileged: bool,
    pub cap_add: Vec<String>,
    pub network_mode: String,
    pub security_opt: Vec<String>,
    pub mounts: Vec<MountFact>,
    #[schemars(
        description = "Host paths the app owns and may write. A RW mount outside them is flagged."
    )]
    pub app_subpaths: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct DockerHostFacts {
    pub host: String,
    pub docker_group: Vec<String>,
    pub daemon: DockerDaemonFacts,
    pub containers: Vec<DockerContainerFacts>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct LxcFacts {
    pub host: String,
    pub vmid: u32,
    pub name: String,
    pub unprivileged: bool,
    #[schemars(description = "`lxc.apparmor.profile`; absent means the runtime default.")]
    pub apparmor_profile: Option<String>,
    #[schemars(
        description = "`lxc.seccomp.profile`; `Some(\"\")` is an explicitly empty profile."
    )]
    pub seccomp_profile: Option<String>,
    pub mounts: Vec<MountFact>,
    pub app_subpaths: Vec<String>,
    #[schemars(description = "The guest's job is backups, so it may mount the backup root.")]
    pub backup_role: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum HardeningFacts {
    DockerHost(DockerHostFacts),
    Lxc(LxcFacts),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum HardeningIssue {
    DockerGroupMember {
        user: String,
    },
    DockerSocketMounted {
        container: String,
    },
    PrivilegedContainer {
        container: String,
    },
    CapAdd {
        container: String,
        capability: String,
    },
    HostNetwork {
        container: String,
    },
    MissingUsernsRemap,
    MissingNoNewPrivileges,
    MissingLiveRestore,
    IccEnabled,
    InsecureRegistry {
        registry: String,
    },
    BroadWritableMount {
        container: String,
        source: String,
    },
    BackupsMounted {
        container: String,
        source: String,
    },
    PrivilegedLxc,
    ApparmorUnconfined,
    EmptySeccomp,
}

impl HardeningIssue {
    #[must_use]
    pub const fn severity(&self) -> Severity {
        match self {
            Self::DockerGroupMember { .. }
            | Self::DockerSocketMounted { .. }
            | Self::PrivilegedContainer { .. }
            | Self::PrivilegedLxc => Severity::Critical,
            Self::CapAdd { .. }
            | Self::HostNetwork { .. }
            | Self::MissingUsernsRemap
            | Self::InsecureRegistry { .. }
            | Self::BackupsMounted { .. }
            | Self::ApparmorUnconfined
            | Self::EmptySeccomp => Severity::High,
            Self::MissingNoNewPrivileges | Self::IccEnabled | Self::BroadWritableMount { .. } => {
                Severity::Medium
            }
            Self::MissingLiveRestore => Severity::Low,
        }
    }

    #[must_use]
    pub fn repair(&self, target: &str) -> Vec<PlannedChange> {
        let daemon = |key: &str, value: &str| {
            vec![
                PlannedChange::new(format!("{target}:/etc/docker/daemon.json"), "overwrite")
                    .with_detail(format!("set {key} = {value}")),
                PlannedChange::new(format!("{target}:docker"), "restart"),
            ]
        };
        let recreate = |container: &str, detail: String| {
            vec![
                PlannedChange::new(format!("{target}:{container}"), "recreate").with_detail(detail),
            ]
        };
        let lxc = |detail: &str| {
            vec![
                PlannedChange::new(target.to_owned(), "reconfigure").with_detail(detail.to_owned()),
                PlannedChange::new(target.to_owned(), "restart"),
            ]
        };
        match self {
            Self::DockerGroupMember { user } => vec![
                PlannedChange::new(format!("{target}:group/docker"), "remove-member")
                    .with_detail(format!("remove {user}; grant exact privileges instead")),
            ],
            Self::DockerSocketMounted { container } => recreate(
                container,
                format!(
                    "drop the {DOCKER_SOCKET} mount; reach the engine through a scoped socket proxy"
                ),
            ),
            Self::PrivilegedContainer { container } => recreate(
                container,
                "drop --privileged; add only the capabilities it needs".into(),
            ),
            Self::CapAdd {
                container,
                capability,
            } => recreate(container, format!("drop cap_add {capability}")),
            Self::HostNetwork { container } => recreate(
                container,
                "move off host networking onto a bridge with explicit ports".into(),
            ),
            Self::MissingUsernsRemap => daemon("userns-remap", "\"default\""),
            Self::MissingNoNewPrivileges => daemon("no-new-privileges", "true"),
            Self::MissingLiveRestore => daemon("live-restore", "true"),
            Self::IccEnabled => daemon("icc", "false"),
            Self::InsecureRegistry { registry } => daemon(
                "insecure-registries",
                &format!("[] (remove {registry}; serve it over TLS)"),
            ),
            Self::BroadWritableMount { container, source } => recreate(
                container,
                format!("mount {source} read-only; keep RW only on the app's own subpath"),
            ),
            Self::BackupsMounted { container, source } => {
                recreate(container, format!("remove the {source} mount"))
            }
            Self::PrivilegedLxc => {
                lxc("convert to unprivileged (unprivileged: 1) with idmapped mounts")
            }
            Self::ApparmorUnconfined => lxc("remove lxc.apparmor.profile: unconfined"),
            Self::EmptySeccomp => lxc("remove the empty lxc.seccomp.profile"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct HardeningFinding {
    #[schemars(description = "The host or guest the finding is about.")]
    pub target: String,
    pub issue: HardeningIssue,
    pub severity: Severity,
    #[schemars(
        description = "What repairing it would change. Nothing runs without an explicit execute."
    )]
    pub repair: Vec<PlannedChange>,
}

impl HardeningFinding {
    fn new(target: &str, issue: HardeningIssue) -> Self {
        Self {
            target: target.to_owned(),
            severity: issue.severity(),
            repair: issue.repair(target),
            issue,
        }
    }
}

fn within(source: &str, roots: &[String]) -> bool {
    roots.iter().any(|r| Path::new(source).starts_with(r))
}

fn mount_issues(
    container: &str,
    mounts: &[MountFact],
    app_subpaths: &[String],
    backup_role: bool,
) -> Vec<HardeningIssue> {
    let mut out = Vec::new();
    for m in mounts {
        if m.source == DOCKER_SOCKET {
            out.push(HardeningIssue::DockerSocketMounted {
                container: container.to_owned(),
            });
            continue;
        }
        if !backup_role && Path::new(&m.source).starts_with(BACKUPS_ROOT) {
            out.push(HardeningIssue::BackupsMounted {
                container: container.to_owned(),
                source: m.source.clone(),
            });
            continue;
        }
        if !m.read_only && !within(&m.source, app_subpaths) {
            out.push(HardeningIssue::BroadWritableMount {
                container: container.to_owned(),
                source: m.source.clone(),
            });
        }
    }
    out
}

fn docker_issues(facts: &DockerHostFacts) -> Vec<HardeningIssue> {
    let d = &facts.daemon;
    let mut out: Vec<HardeningIssue> = facts
        .docker_group
        .iter()
        .map(|user| HardeningIssue::DockerGroupMember { user: user.clone() })
        .collect();
    out.extend(
        [
            (
                DaemonSetting::UsernsRemap,
                HardeningIssue::MissingUsernsRemap,
            ),
            (
                DaemonSetting::NoNewPrivileges,
                HardeningIssue::MissingNoNewPrivileges,
            ),
            (
                DaemonSetting::LiveRestore,
                HardeningIssue::MissingLiveRestore,
            ),
            (DaemonSetting::IccDisabled, HardeningIssue::IccEnabled),
        ]
        .into_iter()
        .filter(|(setting, _)| !d.hardened.contains(setting))
        .map(|(_, issue)| issue),
    );
    out.extend(
        d.insecure_registries
            .iter()
            .map(|r| HardeningIssue::InsecureRegistry {
                registry: r.clone(),
            }),
    );
    for c in &facts.containers {
        let name = || c.name.clone();
        if c.privileged {
            out.push(HardeningIssue::PrivilegedContainer { container: name() });
        }
        out.extend(c.cap_add.iter().map(|cap| HardeningIssue::CapAdd {
            container: name(),
            capability: cap.clone(),
        }));
        if c.network_mode == "host" {
            out.push(HardeningIssue::HostNetwork { container: name() });
        }
        if c.security_opt
            .iter()
            .any(|o| o == "apparmor=unconfined" || o == "apparmor:unconfined")
        {
            out.push(HardeningIssue::ApparmorUnconfined);
        }
        if c.security_opt
            .iter()
            .any(|o| o == "seccomp=unconfined" || o == "seccomp:unconfined")
        {
            out.push(HardeningIssue::EmptySeccomp);
        }
        out.extend(mount_issues(&c.name, &c.mounts, &c.app_subpaths, false));
    }
    out
}

fn lxc_issues(facts: &LxcFacts) -> Vec<HardeningIssue> {
    let mut out = Vec::new();
    if !facts.unprivileged {
        out.push(HardeningIssue::PrivilegedLxc);
    }
    if facts.apparmor_profile.as_deref() == Some("unconfined") {
        out.push(HardeningIssue::ApparmorUnconfined);
    }
    if facts
        .seccomp_profile
        .as_deref()
        .is_some_and(|p| p.trim().is_empty())
    {
        out.push(HardeningIssue::EmptySeccomp);
    }
    out.extend(mount_issues(
        &facts.name,
        &facts.mounts,
        &facts.app_subpaths,
        facts.backup_role,
    ));
    out
}

#[must_use]
pub fn audit(facts: &HardeningFacts) -> Vec<HardeningFinding> {
    match facts {
        HardeningFacts::DockerHost(f) => docker_issues(f)
            .into_iter()
            .map(|i| HardeningFinding::new(&f.host, i))
            .collect(),
        HardeningFacts::Lxc(f) => {
            let target = format!("{}/lxc/{}", f.host, f.vmid);
            lxc_issues(f)
                .into_iter()
                .map(|i| HardeningFinding::new(&target, i))
                .collect()
        }
    }
}

#[async_trait::async_trait]
pub trait HardeningProvider: Send + Sync {
    fn name(&self) -> &str;
    async fn facts(&self) -> Result<Vec<HardeningFacts>>;
    async fn apply(&self, finding: &HardeningFinding) -> Result<()>;
}

static PROVIDERS: LazyLock<RwLock<Vec<Arc<dyn HardeningProvider>>>> =
    LazyLock::new(|| RwLock::new(Vec::new()));

pub fn register_provider(provider: Arc<dyn HardeningProvider>) {
    let mut g = PROVIDERS.write().unwrap_or_else(PoisonError::into_inner);
    g.retain(|p| p.name() != provider.name());
    g.push(provider);
}

pub fn providers() -> Vec<Arc<dyn HardeningProvider>> {
    PROVIDERS
        .read()
        .unwrap_or_else(PoisonError::into_inner)
        .clone()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct RepairOutcome {
    pub finding: HardeningFinding,
    #[schemars(description = "False when only planned (the default).")]
    pub applied: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

pub async fn repair(execute: bool) -> Result<Vec<RepairOutcome>> {
    let mut out = Vec::new();
    for provider in providers() {
        for facts in provider.facts().await? {
            for finding in audit(&facts) {
                let (applied, error) = if execute {
                    match provider.apply(&finding).await {
                        Ok(()) => (true, None),
                        Err(e) => (false, Some(format!("{e:#}"))),
                    }
                } else {
                    (false, None)
                };
                out.push(RepairOutcome {
                    finding,
                    applied,
                    error,
                });
            }
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bind(source: &str, read_only: bool) -> MountFact {
        MountFact {
            source: source.into(),
            target: "/x".into(),
            read_only,
        }
    }

    fn issues(facts: &HardeningFacts) -> Vec<HardeningIssue> {
        audit(facts).into_iter().map(|f| f.issue).collect()
    }

    #[test]
    fn an_open_docker_host_flags_every_gap() {
        let facts = HardeningFacts::DockerHost(DockerHostFacts {
            host: "build-host".into(),
            docker_group: vec!["orca".into()],
            daemon: DockerDaemonFacts {
                insecure_registries: vec!["registry.lan:3000".into()],
                ..DockerDaemonFacts::default()
            },
            containers: vec![DockerContainerFacts {
                name: "buildkit".into(),
                privileged: true,
                cap_add: vec!["SYS_ADMIN".into()],
                network_mode: "host".into(),
                mounts: vec![
                    bind(DOCKER_SOCKET, false),
                    bind("/mnt/data/media", false),
                    bind("/mnt/data/app/config", false),
                    bind("/mnt/backups/app", true),
                ],
                app_subpaths: vec!["/mnt/data/app".into()],
                ..DockerContainerFacts::default()
            }],
        });
        let found = issues(&facts);
        for want in [
            HardeningIssue::DockerGroupMember {
                user: "orca".into(),
            },
            HardeningIssue::MissingUsernsRemap,
            HardeningIssue::MissingNoNewPrivileges,
            HardeningIssue::MissingLiveRestore,
            HardeningIssue::IccEnabled,
            HardeningIssue::InsecureRegistry {
                registry: "registry.lan:3000".into(),
            },
            HardeningIssue::PrivilegedContainer {
                container: "buildkit".into(),
            },
            HardeningIssue::HostNetwork {
                container: "buildkit".into(),
            },
            HardeningIssue::DockerSocketMounted {
                container: "buildkit".into(),
            },
            HardeningIssue::BroadWritableMount {
                container: "buildkit".into(),
                source: "/mnt/data/media".into(),
            },
            HardeningIssue::BackupsMounted {
                container: "buildkit".into(),
                source: "/mnt/backups/app".into(),
            },
        ] {
            assert!(found.contains(&want), "missing {want:?}");
        }
        assert!(!found.iter().any(|i| matches!(
            i,
            HardeningIssue::BroadWritableMount { source, .. } if source == "/mnt/data/app/config"
        )));
    }

    #[test]
    fn a_hardened_host_is_clean() {
        let facts = HardeningFacts::DockerHost(DockerHostFacts {
            host: "h".into(),
            daemon: DockerDaemonFacts {
                hardened: vec![
                    DaemonSetting::UsernsRemap,
                    DaemonSetting::NoNewPrivileges,
                    DaemonSetting::LiveRestore,
                    DaemonSetting::IccDisabled,
                ],
                ..DockerDaemonFacts::default()
            },
            ..DockerHostFacts::default()
        });
        assert_eq!(audit(&facts), Vec::new());
    }

    #[test]
    fn a_privileged_unconfined_lxc_is_flagged_with_a_plan() {
        let facts = HardeningFacts::Lxc(LxcFacts {
            host: "node".into(),
            vmid: 115,
            name: "app".into(),
            apparmor_profile: Some("unconfined".into()),
            seccomp_profile: Some(String::new()),
            ..LxcFacts::default()
        });
        let found = audit(&facts);
        let kinds: Vec<_> = found.iter().map(|f| f.issue.clone()).collect();
        assert_eq!(
            kinds,
            vec![
                HardeningIssue::PrivilegedLxc,
                HardeningIssue::ApparmorUnconfined,
                HardeningIssue::EmptySeccomp
            ]
        );
        assert!(
            found
                .iter()
                .all(|f| f.target == "node/lxc/115" && !f.repair.is_empty())
        );
    }

    #[test]
    fn a_backup_guest_may_mount_the_backup_root() {
        let facts = HardeningFacts::Lxc(LxcFacts {
            unprivileged: true,
            backup_role: true,
            mounts: vec![bind("/mnt/backups", false)],
            app_subpaths: vec!["/mnt/backups".into()],
            ..LxcFacts::default()
        });
        assert_eq!(audit(&facts), Vec::new());
    }
}
