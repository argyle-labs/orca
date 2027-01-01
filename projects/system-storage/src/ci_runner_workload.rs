use std::fmt::Write as _;
use std::path::Path;

use contract::plan::{ExecutionPlan, PlannedChange};

use crate::disk_guard::{self, DiskGuardConfig};

pub const MIGRATE_ACTION: &str = "ci-runner.migrate";

pub const DEFAULT_IMAGE: &str = "quay.io/podman/stable";

const INNER_UID: u32 = 1000;

const INNER_SOCKET: &str = "unix:///run/user/1000/podman/podman.sock";

const FORBIDDEN_SOCKETS: &[&str] = &[
    "/var/run/docker.sock",
    "/run/docker.sock",
    "/run/podman/podman.sock",
    "/var/run/podman/podman.sock",
];

#[orca::object(
    eq,
    description = "An act_runner declared as a rootless Podman workload. Jobs run in a nested rootless Podman inside the container; the host socket is never mounted and the cache lives on one declared path under a budget that the disk guard prunes."
)]
pub struct CiRunnerWorkload {
    pub name: String,
    pub host: String,
    #[orca(default)]
    pub image: Option<String>,
    #[orca(description = "Unprivileged host account that owns the rootless Podman store.")]
    pub run_as: String,
    #[orca(description = "Absolute cache path, bind-mounted as the runner's cache and work root.")]
    pub cache_root: String,
    pub cache_budget_gb: u64,
    #[orca(default)]
    pub labels: Vec<String>,
    #[orca(default)]
    pub extra_mounts: Vec<String>,
    #[orca(default)]
    pub privileged: bool,
    #[orca(default, description = "Required when `runAs` is root; names why root is unavoidable.")]
    pub root_justification: Option<String>,
}

#[orca::object(copy, eq, hash, rename_all = "kebab-case")]
pub enum CiRunnerViolation {
    RootUser,
    Privileged,
    HostSocketMount,
    InvalidCacheRoot,
    NoCacheBudget,
}

impl CiRunnerViolation {
    #[must_use]
    pub const fn remediation(self) -> &'static str {
        match self {
            Self::RootUser => "run the runner under an unprivileged account with subuid/subgid ranges",
            Self::Privileged => "drop --privileged; nested rootless Podman needs only /dev/fuse",
            Self::HostSocketMount => "remove the engine socket mount; jobs use the in-container rootless Podman",
            Self::InvalidCacheRoot => "move the cache to a dedicated path under /var/lib/<runner>/ or the runner's home",
            Self::NoCacheBudget => "set a cache budget so the disk guard can prune it",
        }
    }
}

#[orca::object(eq)]
pub struct CiRunnerFinding {
    pub workload: String,
    pub host: String,
    pub violation: CiRunnerViolation,
    pub remediation: String,
}

impl CiRunnerWorkload {
    fn image(&self) -> &str {
        self.image.as_deref().unwrap_or(DEFAULT_IMAGE)
    }

    fn runs_as_root(&self) -> bool {
        matches!(self.run_as.as_str(), "root" | "0")
    }

    #[must_use]
    pub fn violations(&self) -> Vec<CiRunnerViolation> {
        let mut found = Vec::new();
        if self.runs_as_root() && self.root_justification.as_deref().is_none_or(str::is_empty) {
            found.push(CiRunnerViolation::RootUser);
        }
        if self.privileged {
            found.push(CiRunnerViolation::Privileged);
        }
        if self.extra_mounts.iter().any(|m| mounts_engine_socket(m)) {
            found.push(CiRunnerViolation::HostSocketMount);
        }
        if disk_guard::validate_ci_roots(&self.disk_guard(), None).is_err()
            || !Path::new(&self.cache_root).is_absolute()
        {
            found.push(CiRunnerViolation::InvalidCacheRoot);
        }
        if self.cache_budget_gb == 0 {
            found.push(CiRunnerViolation::NoCacheBudget);
        }
        found
    }

    #[must_use]
    pub fn findings(&self) -> Vec<CiRunnerFinding> {
        self.violations()
            .into_iter()
            .map(|violation| CiRunnerFinding {
                workload: self.name.clone(),
                host: self.host.clone(),
                violation,
                remediation: violation.remediation().to_owned(),
            })
            .collect()
    }

    #[must_use]
    pub fn disk_guard(&self) -> DiskGuardConfig {
        DiskGuardConfig {
            ci_cache_roots: vec![self.cache_root.clone()],
            ci_cache_budget_gb: Some(self.cache_budget_gb),
            ci_cache_auto_prune: Some(true),
            ..DiskGuardConfig::default()
        }
    }

    #[must_use]
    pub fn act_runner_config(&self) -> String {
        let mut out = String::new();
        let _ = writeln!(out, "runner:\n  capacity: 1\n  labels:");
        for label in &self.labels {
            let _ = writeln!(out, "    - \"{label}:docker://{}\"", self.image());
        }
        let _ = writeln!(
            out,
            "cache:\n  enabled: true\n  dir: /cache/actcache\ncontainer:\n  docker_host: \"{INNER_SOCKET}\"\n  privileged: false\n  workdir_parent: /cache/work\n  valid_volumes: []"
        );
        out
    }

    #[must_use]
    pub fn quadlet(&self) -> String {
        format!(
            "[Unit]\nDescription=act_runner {name} (rootless)\n\n[Container]\nImage={image}\nContainerName={name}\nUser={INNER_UID}\nUserNS=keep-id:uid={INNER_UID},gid={INNER_UID}\nAddDevice=/dev/fuse\nSecurityLabelDisable=true\nNoNewPrivileges=false\nDropCapability=ALL\nVolume={cache}:/cache:Z\nVolume=%h/.config/act_runner:/config:ro,Z\nExec=sh -c 'podman system service --time=0 {INNER_SOCKET} & exec act_runner daemon --config /config/config.yaml'\n\n[Service]\nRestart=always\n\n[Install]\nWantedBy=default.target\n",
            name = self.name,
            image = self.image(),
            cache = self.cache_root,
        )
    }

    #[must_use]
    pub fn migration_plan(&self) -> ExecutionPlan {
        let inputs: contract::JsonAny = serde_json::json!({ "name": self.name, "host": self.host }).into();
        let unit = format!("~{}/.config/containers/systemd/{}.container", self.run_as, self.name);
        let changes = vec![
            PlannedChange::new(unit, "write").with_detail("rootless Podman quadlet, no host socket, unprivileged"),
            PlannedChange::new(format!("~{}/.config/act_runner/config.yaml", self.run_as), "write")
                .with_detail("jobs target the in-container Podman socket"),
            PlannedChange::new(self.cache_root.clone(), "budget").with_detail(format!(
                "ci-cache budget {} GB, pruned hourly",
                self.cache_budget_gb
            )),
            PlannedChange::new(format!("{}@{}", self.name, self.host), "retire")
                .with_detail("stop the rootful runner and its docker.sock mount once the rootless one registers"),
        ];
        ExecutionPlan::generic(MIGRATE_ACTION, inputs.clone())
            .detailed(format!("Move CI runner {} on {} to rootless Podman", self.name, self.host), changes)
            .replaying(inputs)
    }
}

fn mounts_engine_socket(mount: &str) -> bool {
    let source = mount.split(':').next().unwrap_or(mount);
    FORBIDDEN_SOCKETS.contains(&source) || source.ends_with("/podman.sock") || source.ends_with("/docker.sock")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn baldur() -> CiRunnerWorkload {
        CiRunnerWorkload {
            name: "ci-baldur".into(),
            host: "baldur".into(),
            image: None,
            run_as: "ci".into(),
            cache_root: "/var/lib/ci-runner/cache".into(),
            cache_budget_gb: 20,
            labels: vec!["linux".into()],
            extra_mounts: Vec::new(),
            privileged: false,
            root_justification: None,
        }
    }

    #[test]
    fn a_rootless_declared_runner_is_clean() {
        assert!(baldur().violations().is_empty());
    }

    #[test]
    fn root_privileged_and_socket_mounts_are_findings() {
        let bad = CiRunnerWorkload {
            run_as: "root".into(),
            privileged: true,
            extra_mounts: vec!["/var/run/docker.sock:/var/run/docker.sock".into()],
            cache_root: "/var/lib/docker".into(),
            cache_budget_gb: 0,
            ..baldur()
        };
        assert_eq!(
            bad.violations(),
            vec![
                CiRunnerViolation::RootUser,
                CiRunnerViolation::Privileged,
                CiRunnerViolation::HostSocketMount,
                CiRunnerViolation::InvalidCacheRoot,
                CiRunnerViolation::NoCacheBudget,
            ]
        );
        assert!(bad.findings().iter().all(|f| !f.remediation.is_empty()));
    }

    #[test]
    fn root_with_a_justification_is_allowed() {
        let justified = CiRunnerWorkload {
            run_as: "root".into(),
            root_justification: Some("kernel module build".into()),
            ..baldur()
        };
        assert!(justified.violations().is_empty());
    }

    #[test]
    fn the_rendered_units_never_reach_the_host_engine() {
        let w = baldur();
        let unit = w.quadlet();
        assert!(!unit.contains("docker.sock"));
        assert!(!unit.contains("--privileged"));
        assert!(unit.contains("Volume=/var/lib/ci-runner/cache:/cache:Z"));
        let cfg = w.act_runner_config();
        assert!(cfg.contains(INNER_SOCKET));
        assert!(cfg.contains("privileged: false"));
    }

    #[test]
    fn the_disk_guard_budget_and_prune_follow_the_workload() {
        let g = baldur().disk_guard();
        assert_eq!(g.ci_cache_roots, vec!["/var/lib/ci-runner/cache".to_owned()]);
        assert_eq!(g.ci_cache_budget_gb, Some(20));
        assert!(g.ci_cache_auto_prune());
    }
}
