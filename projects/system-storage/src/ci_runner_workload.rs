use std::path::{Path, PathBuf};

use container_runtime::{ContainerMount, RuntimeKind};
use containers::hardening::{
    NetworkMode, PidMode, WorkloadProfile, WorkloadRole, WorkloadSourceKind,
};
use contract::api::{Mutation, Singleton};
use contract::plan::{ExecutionPlan, PlannedChange};
use contract::resource::{
    Listed, Resource, ResourceDecl, ResourceStore, SubResource, SubResourceDecl,
};
use contract::{OrcaError, ToolCtx};
use utils::BoxFuture;

use crate::disk_guard::{self, DiskGuardConfig};

pub const CONFIG_NOUN: &str = "ci.runner";

pub const MIGRATE_ACTION: &str = <CiRunnerMigrate as SubResourceDecl>::TOOL.name;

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
    args,
    no_default,
    description = "An act_runner declared as a rootless Podman workload. Jobs run in a nested rootless Podman inside the container; the host socket is never mounted and the cache lives on one declared path under a budget that the disk guard prunes.",
    filter(name = CiRunnerFilter, description = "Which CI runners a list returns."),
    sort(name = CiRunnerSortKey, description = "What a CI runner list is ordered by."),
    resource = "ci-runners",
    view(group = Operations, order = 3, primary = "id"),
    verbs(list, get, upsert, delete),
    sub(migrate = CiRunnerMigrate),
)]
pub struct CiRunnerWorkload {
    #[arg(long)]
    #[orca(sort(default, ci), search)]
    pub id: String,
    #[arg(long)]
    #[orca(filter, search)]
    pub host: String,
    #[arg(long)]
    #[orca(default)]
    pub image: Option<String>,
    #[arg(long)]
    #[orca(description = "Unprivileged host account that owns the rootless Podman store.")]
    pub run_as: String,
    #[arg(long)]
    #[orca(description = "Absolute cache path, bind-mounted as the runner's cache and work root.")]
    pub cache_root: String,
    #[arg(long)]
    pub cache_budget_gb: u64,
    #[arg(long = "label")]
    #[orca(default)]
    pub labels: Vec<String>,
    #[arg(long = "extra-mount")]
    #[orca(default)]
    pub extra_mounts: Vec<String>,
    #[arg(long)]
    #[orca(default)]
    pub privileged: bool,
    #[arg(long)]
    #[orca(
        default,
        description = "Required when `runAs` is root; names why root is unavoidable."
    )]
    pub root_justification: Option<String>,
}

#[orca::object(args, no_default, description = "Address a CI runner by name.")]
pub struct CiRunnerKey {
    #[arg(long)]
    pub id: String,
}

fn local_owner() -> String {
    system::host_identity::machine_id().to_owned()
}

fn stored() -> anyhow::Result<Vec<CiRunnerWorkload>> {
    let rows = db::pool::Db::process()
        .read(|conn| db::config_store::list(conn, Some(CONFIG_NOUN), None))?;
    let mut runners = rows
        .iter()
        .map(|row| wire::stored::decode::<CiRunnerWorkload>(CONFIG_NOUN, &row.json))
        .collect::<anyhow::Result<Vec<_>>>()?;
    runners.sort_by(|a, b| a.id.cmp(&b.id));
    runners.dedup_by(|a, b| a.id == b.id);
    Ok(runners)
}

fn find(name: &str) -> anyhow::Result<CiRunnerWorkload> {
    stored()?
        .into_iter()
        .find(|r| r.id == name)
        .ok_or_else(|| OrcaError::not_found(format!("no CI runner named `{name}`")).into())
}

fn writer(ctx: &ToolCtx) -> String {
    ctx.verified_caller()
        .map_or_else(|| "local".to_owned(), |c| c.user_id.clone())
}

fn planned(
    tool: &str,
    runner: &CiRunnerWorkload,
    action: &str,
    summary: String,
) -> anyhow::Result<Mutation<CiRunnerWorkload>> {
    let inputs: contract::JsonAny = serde_json::to_value(runner)?.into();
    let plan = ExecutionPlan::generic(tool, inputs).detailed(
        summary,
        vec![PlannedChange::new(
            format!("ci-runners/{}", runner.id),
            action,
        )],
    );
    Ok(Mutation::Plan {
        plan: Box::new(plan),
    })
}

impl ResourceStore<Self> for CiRunnerWorkload {
    fn all(_ctx: &ToolCtx) -> BoxFuture<'_, anyhow::Result<Listed<Self>>> {
        Box::pin(async { Ok((tokio::task::spawn_blocking(stored).await??, Vec::new())) })
    }
}

impl Resource for CiRunnerWorkload {
    type Item = Self;
    type Filter = CiRunnerFilter;
    type SortKey = CiRunnerSortKey;
    type Store = Self;
    type Key = CiRunnerKey;
    type Draft = Self;
    type Changes = Singleton;

    fn get(key: CiRunnerKey, _ctx: &ToolCtx) -> BoxFuture<'_, anyhow::Result<Self>> {
        Box::pin(async move { tokio::task::spawn_blocking(move || find(&key.id)).await? })
    }

    fn upsert(draft: Self, ctx: &ToolCtx) -> BoxFuture<'_, anyhow::Result<Mutation<Self>>> {
        Box::pin(async move {
            draft.validate()?;
            if ctx.dry_run() {
                return planned(
                    Self::TOOLS.upsert.name,
                    &draft,
                    "upsert",
                    format!(
                        "CI runner `{}` on {} would be declared",
                        draft.id, draft.host
                    ),
                );
            }
            let json = serde_json::to_string(&draft)?;
            let (local, by) = (local_owner(), writer(ctx));
            let name = draft.id.clone();
            db::pool::Db::process().write(|conn| {
                db::config_store::set(
                    conn,
                    &local,
                    db::config_store::RowKey {
                        host_owner: &local,
                        noun: CONFIG_NOUN,
                        name: &name,
                    },
                    &json,
                    &by,
                )
            })?;
            Ok(Mutation::Applied { value: draft })
        })
    }

    fn delete(key: CiRunnerKey, ctx: &ToolCtx) -> BoxFuture<'_, anyhow::Result<Mutation<Self>>> {
        Box::pin(async move {
            let id = key.id.clone();
            let runner = tokio::task::spawn_blocking(move || find(&id)).await??;
            if ctx.dry_run() {
                return planned(
                    Self::TOOLS.delete.name,
                    &runner,
                    "delete",
                    format!("CI runner `{}` would be forgotten", runner.id),
                );
            }
            let (local, by) = (local_owner(), writer(ctx));
            db::pool::Db::process().write(|conn| {
                db::config_store::delete(
                    conn,
                    &local,
                    db::config_store::RowKey {
                        host_owner: &local,
                        noun: CONFIG_NOUN,
                        name: &runner.id,
                    },
                    &by,
                )
            })?;
            Ok(Mutation::Applied { value: runner })
        })
    }
}

#[derive(Debug, Clone, Copy)]
pub struct CiRunnerMigrate;

impl SubResource for CiRunnerMigrate {
    type Of = CiRunnerWorkload;
    type Body = Singleton;
    type Output = CiRunnerWorkload;

    fn post(
        key: CiRunnerKey,
        _body: Singleton,
        _ctx: &ToolCtx,
    ) -> BoxFuture<'_, anyhow::Result<Mutation<CiRunnerWorkload>>> {
        Box::pin(async move {
            let runner = tokio::task::spawn_blocking(move || find(&key.id)).await??;
            runner.validate()?;
            Ok(Mutation::Plan {
                plan: Box::new(runner.migration_plan()),
            })
        })
    }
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
            Self::RootUser => {
                "run the runner under an unprivileged account with subuid/subgid ranges"
            }
            Self::Privileged => "drop --privileged; nested rootless Podman needs only /dev/fuse",
            Self::HostSocketMount => {
                "remove the engine socket mount; jobs use the in-container rootless Podman"
            }
            Self::InvalidCacheRoot => {
                "move the cache to a dedicated path under /var/lib/<runner>/ or the runner's home"
            }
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

    pub fn validate(&self) -> anyhow::Result<()> {
        if self.id.trim().is_empty() {
            return Err(OrcaError::invalid_field("id", "give the runner a name"));
        }
        if self.host.trim().is_empty() {
            return Err(OrcaError::invalid_field(
                "host",
                "name the host the runner runs on",
            ));
        }
        if self.run_as.trim().is_empty() {
            return Err(OrcaError::invalid_field(
                "runAs",
                "name the host account that owns the Podman store",
            ));
        }
        if !Path::new(&self.cache_root).is_absolute() {
            return Err(OrcaError::invalid_field(
                "cacheRoot",
                "must be an absolute path",
            ));
        }
        disk_guard::validate_ci_roots(&self.disk_guard(), None)
    }

    #[must_use]
    pub fn workload_profile(&self) -> WorkloadProfile {
        let mut mounts = vec![ContainerMount {
            source: PathBuf::from(&self.cache_root),
            target: PathBuf::from("/cache"),
            read_only: false,
            source_class: container_runtime::MountSourceClass::Bind,
        }];
        mounts.extend(self.extra_mounts.iter().map(|m| {
            let mut parts = m.split(':');
            let source = parts.next().unwrap_or_default();
            let target = parts.next().unwrap_or(source);
            ContainerMount {
                source: PathBuf::from(source),
                target: PathBuf::from(target),
                read_only: parts
                    .next()
                    .is_some_and(|o| o.split(',').any(|f| f == "ro")),
                source_class: container_runtime::MountSourceClass::Bind,
            }
        }));
        WorkloadProfile {
            id: self.id.clone(),
            system: self.host.clone(),
            workload: self.id.clone(),
            runtime: RuntimeKind::Podman,
            rootless: !self.runs_as_root(),
            privileged: self.privileged,
            user: Some(format!("{INNER_UID}:{INNER_UID}")),
            network: NetworkMode::Bridge,
            pid: PidMode::Private,
            cap_add: Vec::new(),
            mounts,
            source: WorkloadSourceKind::Quadlet,
            source_path: Some(PathBuf::from(format!(
                "~{}/.config/containers/systemd/{}.container",
                self.run_as, self.id
            ))),
            role: WorkloadRole::CiRunner,
        }
    }

    #[must_use]
    pub fn findings(&self) -> Vec<CiRunnerFinding> {
        self.violations()
            .into_iter()
            .map(|violation| CiRunnerFinding {
                workload: self.id.clone(),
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
        let labels = self
            .labels
            .iter()
            .map(|label| format!("    - \"{label}:docker://{}\"\n", self.image()))
            .collect::<Vec<_>>()
            .concat();
        format!(
            "runner:\n  capacity: 1\n  labels:\n{labels}cache:\n  enabled: true\n  dir: /cache/actcache\ncontainer:\n  docker_host: \"{INNER_SOCKET}\"\n  privileged: false\n  workdir_parent: /cache/work\n  valid_volumes: []\n"
        )
    }

    #[must_use]
    pub fn quadlet(&self) -> String {
        format!(
            "[Unit]\nDescription=act_runner {name} (rootless)\n\n[Container]\nImage={image}\nContainerName={name}\nUser={INNER_UID}\nUserNS=keep-id:uid={INNER_UID},gid={INNER_UID}\nAddDevice=/dev/fuse\nSecurityLabelDisable=true\nNoNewPrivileges=false\nDropCapability=ALL\nVolume={cache}:/cache:Z\nVolume=%h/.config/act_runner:/config:ro,Z\nExec=sh -c 'podman system service --time=0 {INNER_SOCKET} & exec act_runner daemon --config /config/config.yaml'\n\n[Service]\nRestart=always\n\n[Install]\nWantedBy=default.target\n",
            name = self.id,
            image = self.image(),
            cache = self.cache_root,
        )
    }

    #[must_use]
    pub fn migration_plan(&self) -> ExecutionPlan {
        let inputs: contract::JsonAny = serde_json::json!({ "id": self.id }).into();
        let unit = format!(
            "~{}/.config/containers/systemd/{}.container",
            self.run_as, self.id
        );
        let changes = vec![
            PlannedChange::new(unit, "write")
                .with_detail("rootless Podman quadlet, no host socket, unprivileged"),
            PlannedChange::new(
                format!("~{}/.config/act_runner/config.yaml", self.run_as),
                "write",
            )
            .with_detail("jobs target the in-container Podman socket"),
            PlannedChange::new(self.cache_root.clone(), "budget").with_detail(format!(
                "ci-cache budget {} GB, pruned hourly",
                self.cache_budget_gb
            )),
            PlannedChange::new(format!("{}@{}", self.id, self.host), "retire").with_detail(
                "stop the rootful runner and its docker.sock mount once the rootless one registers",
            ),
        ];
        ExecutionPlan::generic(MIGRATE_ACTION, inputs.clone())
            .detailed(
                format!(
                    "Move CI runner {} on {} to rootless Podman",
                    self.id, self.host
                ),
                changes,
            )
            .replaying(inputs)
    }
}

fn mounts_engine_socket(mount: &str) -> bool {
    let source = mount.split(':').next().unwrap_or(mount);
    FORBIDDEN_SOCKETS.contains(&source)
        || source.ends_with("/podman.sock")
        || source.ends_with("/docker.sock")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn baldur() -> CiRunnerWorkload {
        CiRunnerWorkload {
            id: "ci-baldur".into(),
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
    fn the_hardening_audit_sees_a_declared_runner_as_a_clean_rootless_workload() {
        let inventory = containers::hardening::WorkloadInventory {
            workloads: vec![baldur().workload_profile()],
            daemons: Vec::new(),
        };
        let mut policy = containers::hardening::HardeningPolicy::default();
        policy
            .writable_host_paths
            .push(PathBuf::from("/var/lib/ci-runner"));
        assert!(containers::hardening::audit(&inventory, |_| policy.clone()).is_empty());
    }

    #[test]
    fn the_hardening_audit_flags_a_socket_mounted_privileged_runner() {
        let bad = CiRunnerWorkload {
            privileged: true,
            extra_mounts: vec!["/var/run/docker.sock:/var/run/docker.sock".into()],
            ..baldur()
        };
        let inventory = containers::hardening::WorkloadInventory {
            workloads: vec![bad.workload_profile()],
            daemons: Vec::new(),
        };
        let findings = containers::hardening::audit(&inventory, |_| {
            containers::hardening::HardeningPolicy::default()
        });
        assert!(findings.len() >= 2, "{findings:?}");
    }

    #[test]
    fn migrate_is_the_v1_sub_verb_and_its_plan_names_the_host() {
        assert_eq!(MIGRATE_ACTION, "ci-runners.migrate.create");
        let plan = baldur().migration_plan();
        let text = serde_json::to_string(&plan).unwrap();
        assert!(text.contains("baldur"), "{text}");
        assert!(text.contains(MIGRATE_ACTION), "{text}");
    }

    #[test]
    fn validate_refuses_a_relative_cache_root_and_a_blank_name() {
        assert!(baldur().validate().is_ok());
        assert!(
            CiRunnerWorkload {
                cache_root: "cache".into(),
                ..baldur()
            }
            .validate()
            .is_err()
        );
        assert!(
            CiRunnerWorkload {
                id: " ".into(),
                ..baldur()
            }
            .validate()
            .is_err()
        );
    }

    #[test]
    fn the_disk_guard_budget_and_prune_follow_the_workload() {
        let g = baldur().disk_guard();
        assert_eq!(
            g.ci_cache_roots,
            vec!["/var/lib/ci-runner/cache".to_owned()]
        );
        assert_eq!(g.ci_cache_budget_gb, Some(20));
        assert!(g.ci_cache_auto_prune());
    }
}
