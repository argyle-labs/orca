pub mod publish;

use async_trait::async_trait;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, PoisonError, RwLock};
use thiserror::Error;
use utils::id::Id;
use utils::op_wire::{decode_args, encode_reply, op_failed};

pub use plugin_abi::{ProvisioningConfig, ProxmoxProvisioning};

pub const OP_LAUNCH: &str = "launch";
pub const OP_STOP: &str = "stop";
pub const OP_RESTART: &str = "restart";
pub const OP_PROVISION: &str = "provision";
pub const OP_DESTROY: &str = "destroy";
pub const OP_ADOPT: &str = "adopt";
pub const OP_STATUS: &str = "status";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
#[schemars(
    description = "What actually executes a workload. Orthogonal to [`TargetKind`] (the management surface) and to the host. This is the axis the migration engine's per-runtime translators key on."
)]
pub enum Runtime {
    #[schemars(description = "Docker engine.")]
    Docker,
    #[schemars(description = "Podman engine (rootful or rootless).")]
    Podman,
    #[schemars(description = "System container (Proxmox `pct` LXC, …).")]
    Lxc,
    #[schemars(description = "Full virtual machine (Proxmox `qm`, libvirt, …).")]
    Vm,
}

impl Runtime {
    #[must_use]
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::Docker => "docker",
            Self::Podman => "podman",
            Self::Lxc => "lxc",
            Self::Vm => "vm",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
#[schemars(
    description = "How orca provisions and manages a workload on a given [`Runtime`]. Orthogonal to the runtime: e.g. a `Docker` runtime can be driven via `Dockge`, a raw `Compose` file, or the plain `Cli`. An `Lxc`/`Vm` runtime is driven via `Proxmox`. Kept open-ended so new management surfaces don't force a runtime change."
)]
pub enum TargetKind {
    #[schemars(
        description = "Driven directly via the runtime's own CLI/API (plain `docker`/`podman`)."
    )]
    Cli,
    #[schemars(
        description = "Managed through a Dockge instance (compose stacks behind Dockge's API)."
    )]
    Dockge,
    #[schemars(description = "A `docker-compose.yml` / compose project applied directly.")]
    Compose,
    #[schemars(description = "Provisioned through Proxmox (`pct` for LXC, `qm` for VMs).")]
    Proxmox,
    #[schemars(description = "A systemd/podman quadlet unit.")]
    Quadlet,
}

impl TargetKind {
    #[must_use]
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::Cli => "cli",
            Self::Dockge => "dockge",
            Self::Compose => "compose",
            Self::Proxmox => "proxmox",
            Self::Quadlet => "quadlet",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
#[schemars(
    description = "A capability a target supports. Consumers check these before invoking an operation so an unsupported call fails fast rather than at the transport."
)]
pub enum DeployCapability {
    #[schemars(description = "Provision + start a workload on this target.")]
    Launch,
    #[schemars(description = "Stop a running workload (without destroying it).")]
    Stop,
    #[schemars(description = "Restart a workload.")]
    Restart,
    #[schemars(description = "Stream/tail the workload's logs.")]
    Logs,
    #[schemars(description = "Open an interactive/exec shell into the workload.")]
    Shell,
    #[schemars(description = "Report resource metrics for the workload.")]
    Metrics,
    #[schemars(description = "Snapshot the workload (pre-migration restore point).")]
    Snapshot,
    #[schemars(
        description = "Accept a workload migrated in from another runtime (the receiving half of the cross-runtime migration engine)."
    )]
    Migrate,
    #[schemars(
        description = "Materialize a new instance from a spec (`provision`). The create-half of the transfer engine; a target that can stand up fresh workloads has it."
    )]
    Provision,
    #[schemars(
        description = "Tear an instance down (`destroy`). The retire-half of the transfer engine."
    )]
    Destroy,
    #[schemars(description = "Adopt an existing, unmanaged instance into management (`adopt`).")]
    Adopt,
    #[schemars(
        description = "Report an instance's lifecycle state without mutating it (`status`)."
    )]
    Status,
}

impl DeployCapability {
    #[must_use]
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::Launch => "launch",
            Self::Stop => "stop",
            Self::Restart => "restart",
            Self::Logs => "logs",
            Self::Shell => "shell",
            Self::Metrics => "metrics",
            Self::Snapshot => "snapshot",
            Self::Migrate => "migrate",
            Self::Provision => "provision",
            Self::Destroy => "destroy",
            Self::Adopt => "adopt",
            Self::Status => "status",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[schemars(
    description = "The composite identity of a deploy target: the discrete `(host, runtime, kind)` triple. This is the registry key — compared field-by-field, never collapsed into a single string. Cheap to clone and `Hash`/`Eq` so it can key maps and dedupe registrations."
)]
pub struct TargetId {
    #[schemars(
        description = "The machine the workload runs on. Free-form (orca does not enumerate hosts): `host-a`, `host-b`, `host-e`, `host-f`, …"
    )]
    pub host: String,
    pub runtime: Runtime,
    pub kind: TargetKind,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[schemars(
    description = "A deploy target as registered with orca: its composite [`TargetId`], the endpoint it reaches, and the capabilities it advertises. This is the row `deploy.list` surfaces and the topology aggregator turns into a node."
)]
pub struct Target {
    pub uuid: Id,
    #[schemars(
        description = "Composite identity — `(host, runtime, kind)`, the three independent axes."
    )]
    pub id: TargetId,
    #[schemars(
        description = "Human-readable endpoint, e.g. `proxmox:pve/lxc`, `docker:unix:///…`, `dockge://host:5001`. Never contains secrets."
    )]
    pub endpoint: String,
    pub capabilities: Vec<DeployCapability>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "Typed, per-runtime placement + sizing profile this target provisions against (Proxmox: node / endpoint / storage / cores / memory). Absent for a container target that needs no sizing. Read alongside the [`WorkloadSpec`] at launch: the spec is the *what*, this is the *where/how*."
    )]
    pub provisioning: Option<ProvisioningConfig>,
    #[serde(default)]
    #[schemars(
        description = "Host directories bind mounts on this target must live under. Empty means no host path may be bound."
    )]
    pub data_roots: Vec<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
#[schemars(
    description = "A workload as orca asks a target to place it. Runtime-agnostic on purpose: the same descriptor is handed to any target kind, and each adapter binds it to its native form (compose service, LXC config, qm/cloud-init, quadlet). This is the seed of the Stage-4 portable workload spec — kept intentionally small for Stage 1 (launch round-trips it; richer fields land with migrate)."
)]
pub struct WorkloadSpec {
    #[schemars(description = "Stable workload name within the target.")]
    pub name: String,
    #[serde(default)]
    #[schemars(
        description = "Image / template / rootfs source (`docker.io/lib/x`, an LXC template, a VM image id). Interpreted by the receiving adapter."
    )]
    pub image: Option<String>,
    #[serde(default)]
    #[schemars(
        description = "Environment variables to inject (never secrets in plaintext — secret refs are resolved by the adapter at apply time)."
    )]
    pub env: Vec<EnvVar>,
    #[serde(default)]
    #[schemars(description = "Mount/volume bindings (`source:target`).")]
    pub mounts: Vec<Mount>,
    #[serde(default)]
    #[schemars(
        description = "Published ports (`ip:host_port:container_port[/proto]`). The bind address is mandatory; see [`crate::publish::check_publish`]."
    )]
    pub ports: Vec<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[schemars(
        description = "Also publish every port on `127.0.0.1`, for same-host clients such as a reverse proxy whose upstream is loopback."
    )]
    pub loopback_publish: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "GPUs to pass through to the workload. Absent means none.")]
    pub gpu: Option<GpuRequest>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "Numeric uid/gid the primary container runs as. Absent leaves the image default."
    )]
    pub run_as: Option<RunAs>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[schemars(
        description = "Files the primary container reads from orca secrets. Sealed by core before the target sees the spec; never env, never plaintext at rest."
    )]
    pub secret_files: Vec<WorkloadSecretFile>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[schemars(
        description = "Core-sealed form of every `secret_files` entry across all containers. Filled by core at launch; a declared file with no sealed twin is refused."
    )]
    pub sealed_secrets: Vec<SealedSecret>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[schemars(
        description = "Further containers placed with the primary as one unit. They share the workload's named `volumes` and nothing else."
    )]
    pub containers: Vec<ContainerSpec>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[schemars(
        description = "Named volumes the workload's containers share. Every `volume` mount in a multi-container workload must name one of these."
    )]
    pub volumes: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct RunAs {
    pub uid: u32,
    pub gid: u32,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
#[schemars(description = "One extra container in a multi-container workload.")]
pub struct ContainerSpec {
    #[schemars(description = "Container name, unique within the workload.")]
    pub name: String,
    pub image: String,
    #[serde(default)]
    pub env: Vec<EnvVar>,
    #[serde(default)]
    pub mounts: Vec<Mount>,
    #[serde(default)]
    pub ports: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_as: Option<RunAs>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub secret_files: Vec<WorkloadSecretFile>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[schemars(description = "A file materialized inside a container from an orca secret.")]
pub struct WorkloadSecretFile {
    #[schemars(description = "Orca secret name the value comes from; references are refused.")]
    pub secret: String,
    #[schemars(description = "Absolute in-container path of the file.")]
    pub target: String,
    #[serde(default = "WorkloadSecretFile::default_mode")]
    #[schemars(
        description = "File mode. Owner read and optionally group read only (at most 0o440)."
    )]
    pub mode: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "File owner; absent means the container's `run_as`.")]
    pub owner: Option<RunAs>,
}

impl WorkloadSecretFile {
    const fn default_mode() -> u32 {
        0o400
    }

    #[must_use]
    pub fn new(secret: impl Into<String>, target: impl Into<String>) -> Self {
        Self {
            secret: secret.into(),
            target: target.into(),
            mode: Self::default_mode(),
            owner: None,
        }
    }

    #[must_use]
    pub fn validation_error(&self) -> Option<String> {
        if self.secret.trim().is_empty() {
            return Some(format!("secret file {} names no secret", self.target));
        }
        if self.secret.contains("://") {
            return Some(format!(
                "secret file {}: names a reference; secret files take an orca secret name",
                self.target
            ));
        }
        if !self.target.starts_with('/') {
            return Some(format!(
                "secret file {}: target must be absolute",
                self.target
            ));
        }
        if self.target.split('/').any(|seg| seg == "." || seg == "..") {
            return Some(format!(
                "secret file {}: target has `.` or `..` segments",
                self.target
            ));
        }
        if self.mode & !0o440 != 0 || self.mode & 0o400 == 0 {
            return Some(format!(
                "secret file {}: mode {:o} must grant owner read and at most group read",
                self.target, self.mode
            ));
        }
        None
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[schemars(
    description = "A secret file as the target receives it: a `systemd-creds` blob for `LoadCredentialEncrypted=`, decrypted at start into the unit's private non-swappable credentials directory and bound read-only at `target`.\n\nThreat model: the blob protects the value at rest — on disk, offline, in host backups and disk images — and, when TPM2-sealed (PCR 7), off this machine. It does NOT protect against root, or anyone who can drive systemd or the container runtime, on the running host: they can decrypt the blob or read the running container's file."
)]
pub struct SealedSecret {
    #[schemars(description = "Container the file belongs to; the workload name for the primary.")]
    pub container: String,
    #[schemars(description = "Credential name inside the sealed blob.")]
    pub credential_name: String,
    #[schemars(description = "Host path of the encrypted credential blob.")]
    pub credential: String,
    pub target: String,
    pub mode: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner: Option<RunAs>,
}

#[derive(Debug, Clone, Copy)]
pub struct SealRequest<'a> {
    pub owner: &'a str,
    pub workload: &'a str,
    pub container: &'a str,
    pub file: &'a WorkloadSecretFile,
    pub credential: &'a Path,
}

#[async_trait]
pub trait SecretSealer: Send + Sync {
    async fn seal(&self, req: SealRequest<'_>) -> Result<(), DeployError>;
    async fn remove(&self, dir: &Path) -> Result<(), DeployError>;
    async fn retain_only(&self, workload_dir: &Path, keep: &Path) -> Result<(), DeployError>;
}

static SEALER: RwLock<Option<Arc<dyn SecretSealer>>> = RwLock::new(None);

pub fn install_secret_sealer(sealer: Arc<dyn SecretSealer>) {
    *SEALER.write().unwrap_or_else(PoisonError::into_inner) = Some(sealer);
}

fn installed_sealer() -> Option<Arc<dyn SecretSealer>> {
    SEALER
        .read()
        .unwrap_or_else(PoisonError::into_inner)
        .clone()
}

#[must_use]
pub fn credentials_root() -> Option<PathBuf> {
    utils::home::orca_home().map(|h| h.join("credentials"))
}

fn short_digest(parts: &[&str]) -> String {
    utils::hash::sha256_hex(parts.join("\0").as_bytes())
        .chars()
        .take(32)
        .collect()
}

#[must_use]
pub fn sealed_credential_dir(root: &Path, owner: &str, workload: &str) -> PathBuf {
    root.join(format!("w-{}", short_digest(&[owner, workload])))
}

#[must_use]
pub fn sealed_launch_dir(root: &Path, owner: &str, workload: &str, launch: &Id) -> PathBuf {
    sealed_credential_dir(root, owner, workload).join(format!("g-{launch}"))
}

#[must_use]
pub fn sealed_credential_name(container: &str, target: &str) -> String {
    format!("orca-{}", short_digest(&[container, target]))
}

#[must_use]
pub fn sealed_credential_path(launch_dir: &Path, container: &str, target: &str) -> PathBuf {
    launch_dir.join(format!(
        "{}.cred",
        sealed_credential_name(container, target)
    ))
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct CoreSeal {
    launch: Id,
    digest: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct SealHolder {
    owner: String,
    workload: String,
}

impl SealHolder {
    fn new(owner: &str, workload: &str) -> Self {
        Self {
            owner: owner.to_owned(),
            workload: workload.to_owned(),
        }
    }
}

static CORE_SEALED: LazyLock<RwLock<std::collections::HashMap<SealHolder, CoreSeal>>> =
    LazyLock::new(|| RwLock::new(std::collections::HashMap::new()));
fn core_owner_of(workload: &str) -> Option<String> {
    CORE_SEALED
        .read()
        .unwrap_or_else(PoisonError::into_inner)
        .keys()
        .find(|holder| holder.workload == workload)
        .map(|holder| holder.owner.clone())
}

pub async fn forget_sealed_secrets(owner: &str, workload: &str) -> Result<(), DeployError> {
    CORE_SEALED
        .write()
        .unwrap_or_else(PoisonError::into_inner)
        .remove(&SealHolder::new(owner, workload));
    match (installed_sealer(), credentials_root()) {
        (Some(sealer), Some(root)) => {
            sealer
                .remove(&sealed_credential_dir(&root, owner, workload))
                .await
        }
        _ => Ok(()),
    }
}

async fn forget_destroyed(workload: &str) -> Result<(), DeployError> {
    match core_owner_of(workload) {
        Some(owner) => forget_sealed_secrets(&owner, workload).await,
        None => Ok(()),
    }
}

fn spec_digest(spec: &WorkloadSpec) -> Result<String, DeployError> {
    serde_json::to_vec(spec)
        .map(|bytes| utils::hash::sha256_hex(&bytes))
        .map_err(|e| DeployError::Other(format!("encode workload {}: {e}", spec.name)))
}

#[derive(Debug)]
pub struct SealedWorkload {
    spec: WorkloadSpec,
    owner: String,
    launch: Id,
    digest: String,
}

impl SealedWorkload {
    #[must_use]
    pub const fn spec(&self) -> &WorkloadSpec {
        &self.spec
    }

    #[must_use]
    pub fn owner(&self) -> &str {
        &self.owner
    }

    fn refuse(&self, why: &str) -> DeployError {
        DeployError::Other(format!("refusing workload {}: {why}", self.spec.name))
    }

    pub fn ensure_core_sealed(&self) -> Result<(), DeployError> {
        if spec_digest(&self.spec)? != self.digest {
            return Err(self.refuse("its spec changed after core sealed it"));
        }
        match core_owner_of(&self.spec.name) {
            Some(holder) if holder != self.owner => Err(self.refuse(&format!(
                "the name is held by plugin `{holder}`, not `{}`",
                self.owner
            ))),
            _ => Ok(()),
        }
    }

    pub async fn commit(&self) -> Result<(), DeployError> {
        self.ensure_core_sealed()?;
        CORE_SEALED
            .write()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(
                SealHolder::new(&self.owner, &self.spec.name),
                CoreSeal {
                    launch: self.launch.clone(),
                    digest: self.digest.clone(),
                },
            );
        match (installed_sealer(), credentials_root()) {
            (Some(sealer), Some(root)) => {
                sealer
                    .retain_only(
                        &sealed_credential_dir(&root, &self.owner, &self.spec.name),
                        &sealed_launch_dir(&root, &self.owner, &self.spec.name, &self.launch),
                    )
                    .await
            }
            _ => Ok(()),
        }
    }

    pub async fn abandon(&self) -> Result<(), DeployError> {
        if !self.spec.declares_secret_files() {
            return Ok(());
        }
        match (installed_sealer(), credentials_root()) {
            (Some(sealer), Some(root)) => {
                sealer
                    .remove(&sealed_launch_dir(
                        &root,
                        &self.owner,
                        &self.spec.name,
                        &self.launch,
                    ))
                    .await
            }
            _ => Ok(()),
        }
    }
}

fn sealed_launch_dir_of<'a>(root: &Path, credential: &'a Path) -> Option<&'a Path> {
    let rel = credential.strip_prefix(root).ok()?;
    let parts: Vec<&str> = rel
        .components()
        .map(|c| match c {
            std::path::Component::Normal(part) => part.to_str(),
            std::path::Component::Prefix(_)
            | std::path::Component::RootDir
            | std::path::Component::CurDir
            | std::path::Component::ParentDir => None,
        })
        .collect::<Option<_>>()?;
    match parts.as_slice() {
        [workload, launch, _] if workload.starts_with("w-") && launch.starts_with("g-") => {
            credential.parent()
        }
        _ => None,
    }
}

fn is_container_name(name: &str) -> bool {
    is_volume_name(name) && name != "." && name != ".."
}

impl WorkloadSpec {
    fn declared_secret_files(
        &self,
    ) -> impl Iterator<Item = (&str, &WorkloadSecretFile, Option<RunAs>)> {
        self.secret_files
            .iter()
            .map(|f| (self.name.as_str(), f, self.run_as))
            .chain(self.containers.iter().flat_map(|c| {
                c.secret_files
                    .iter()
                    .map(|f| (c.name.as_str(), f, c.run_as))
            }))
    }

    #[must_use]
    pub fn declares_secret_files(&self) -> bool {
        self.declared_secret_files().next().is_some()
    }

    pub async fn seal_secret_files(&self, owner: &str) -> Result<SealedWorkload, DeployError> {
        let refuse =
            |why: String| DeployError::Other(format!("refusing workload {}: {why}", self.name));
        if !self.sealed_secrets.is_empty() {
            return Err(refuse("`sealed_secrets` is filled by core only".into()));
        }
        if let Some(holder) = core_owner_of(&self.name).filter(|holder| holder != owner) {
            return Err(refuse(format!(
                "the name is held by plugin `{holder}`, not `{owner}`"
            )));
        }
        let launch = Id::mint();
        if !self.declares_secret_files() {
            return Ok(SealedWorkload {
                digest: spec_digest(self)?,
                spec: self.clone(),
                owner: owner.to_owned(),
                launch,
            });
        }
        if owner.trim().is_empty() {
            return Err(refuse("secret files need a known owning plugin".into()));
        }
        let mut errs = self.container_errors();
        errs.extend(self.secret_errors());
        if !errs.is_empty() {
            return Err(refuse(errs.join("; ")));
        }
        let sealer = installed_sealer().ok_or_else(|| {
            refuse("it declares secret files and this host has no sealed secret delivery".into())
        })?;
        let root = credentials_root().ok_or_else(|| refuse("orca home is unknown".into()))?;
        let dir = sealed_launch_dir(&root, owner, &self.name, &launch);
        let mut out = self.clone();
        for (container, file, run_as) in self.declared_secret_files() {
            let credential = sealed_credential_path(&dir, container, &file.target);
            let outcome = sealer
                .seal(SealRequest {
                    owner,
                    workload: &self.name,
                    container,
                    file,
                    credential: &credential,
                })
                .await;
            if let Err(e) = outcome {
                return Err(match sealer.remove(&dir).await {
                    Ok(()) => e,
                    Err(cleanup) => DeployError::Other(format!("{e}; cleanup failed: {cleanup}")),
                });
            }
            out.sealed_secrets.push(SealedSecret {
                container: container.to_owned(),
                credential_name: sealed_credential_name(container, &file.target),
                credential: credential.display().to_string(),
                target: file.target.clone(),
                mode: file.mode,
                owner: file.owner.or(run_as),
            });
        }
        Ok(SealedWorkload {
            digest: spec_digest(&out)?,
            spec: out,
            owner: owner.to_owned(),
            launch,
        })
    }

    #[must_use]
    pub fn sealed_errors(&self, root: Option<&Path>) -> Vec<String> {
        if self.sealed_secrets.is_empty() {
            return if self.declares_secret_files() {
                vec!["declared secret files were not sealed by core".into()]
            } else {
                Vec::new()
            };
        }
        let Some(root) = root else {
            return vec!["orca home is unknown; sealed secrets cannot be checked".into()];
        };
        let mut errs = Vec::new();
        let declared: Vec<_> = self.declared_secret_files().collect();
        if declared.len() != self.sealed_secrets.len() {
            errs.push("sealed secrets do not match the declared secret files".into());
        }
        let launch_dir = self
            .sealed_secrets
            .first()
            .and_then(|s| sealed_launch_dir_of(root, Path::new(&s.credential)));
        let Some(launch_dir) = launch_dir else {
            return vec!["sealed credentials are not under a core launch directory".into()];
        };
        for (container, file, run_as) in declared {
            let expected = sealed_credential_path(launch_dir, container, &file.target);
            let matched = self.sealed_secrets.iter().any(|s| {
                s.container == container
                    && s.target == file.target
                    && s.mode == file.mode
                    && s.owner == file.owner.or(run_as)
                    && Path::new(&s.credential) == expected
                    && s.credential_name == sealed_credential_name(container, &file.target)
            });
            if !matched {
                errs.push(format!(
                    "secret file {} in {container} has no matching core-sealed credential",
                    file.target
                ));
            }
        }
        errs
    }

    #[must_use]
    pub fn container_errors(&self) -> Vec<String> {
        let mut errs = Vec::new();
        if !is_container_name(&self.name) {
            errs.push(format!(
                "workload name `{}` is not a name ([A-Za-z0-9][A-Za-z0-9_.-]*)",
                self.name
            ));
        }
        let mut names = vec![self.name.as_str()];
        for c in &self.containers {
            if !is_container_name(&c.name) || names.contains(&c.name.as_str()) {
                errs.push(format!(
                    "container name `{}` is invalid ([A-Za-z0-9][A-Za-z0-9_.-]*) or repeated",
                    c.name
                ));
            }
            names.push(&c.name);
            if c.image.trim().is_empty() {
                errs.push(format!("container {} has no image", c.name));
            }
            errs.extend(c.mounts.iter().filter_map(Mount::validation_error));
            errs.extend(
                c.ports
                    .iter()
                    .filter_map(|p| publish::check_publish(p).err())
                    .map(|e| e.to_string()),
            );
        }
        if !self.containers.is_empty() {
            let undeclared = self
                .mounts
                .iter()
                .chain(self.containers.iter().flat_map(|c| &c.mounts))
                .filter(|m| m.kind == MountKind::Volume && !self.volumes.contains(&m.source));
            errs.extend(undeclared.map(|m| {
                format!(
                    "volume `{}` at {} is not a declared shared volume",
                    m.source, m.target
                )
            }));
        }
        errs.extend(self.volumes.iter().filter(|v| !is_volume_name(v)).map(|v| {
            format!("shared volume `{v}` is not a volume name ([A-Za-z0-9][A-Za-z0-9_.-]*)")
        }));
        errs
    }

    fn plain_text_fields(&self) -> Vec<(String, &str)> {
        let mut fields = vec![("workload name".to_owned(), self.name.as_str())];
        fields.extend(self.image.as_deref().map(|i| ("image".to_owned(), i)));
        fields.extend(
            self.volumes
                .iter()
                .map(|v| ("volume".to_owned(), v.as_str())),
        );
        let parts = std::iter::once((
            self.env.as_slice(),
            self.mounts.as_slice(),
            self.ports.as_slice(),
        ))
        .chain(
            self.containers
                .iter()
                .map(|c| (c.env.as_slice(), c.mounts.as_slice(), c.ports.as_slice())),
        );
        for c in &self.containers {
            fields.push((format!("container {}", c.name), c.name.as_str()));
            fields.push((format!("container {} image", c.name), c.image.as_str()));
        }
        for (env, mounts, ports) in parts {
            for e in env {
                fields.push((format!("env {}", e.key), e.key.as_str()));
                fields.push((format!("env {}", e.key), e.value.as_str()));
            }
            for m in mounts {
                fields.push((format!("mount {}", m.target), m.source.as_str()));
                fields.push((format!("mount {}", m.target), m.target.as_str()));
            }
            fields.extend(ports.iter().map(|p| ("port".to_owned(), p.as_str())));
        }
        fields
    }

    #[must_use]
    pub fn secret_ref_errors(&self, schemes: &[String]) -> Vec<String> {
        let mut errs: Vec<String> = self
            .plain_text_fields()
            .into_iter()
            .filter(|(_, text)| utils::secret::carries_secret_reference(text, schemes))
            .map(|(label, _)| {
                format!("{label} carries a secret reference; declare it as a secret file instead")
            })
            .collect();
        errs.dedup();
        errs
    }

    #[must_use]
    pub fn secret_errors(&self) -> Vec<String> {
        let mut errs: Vec<String> = Vec::new();
        for (container, file, run_as) in self.declared_secret_files() {
            errs.extend(file.validation_error());
            let owner_uid = file.owner.or(run_as).map(|o| o.uid);
            if owner_uid == Some(0) && run_as.is_none_or(|r| r.uid != 0) {
                errs.push(format!(
                    "secret file {} in {container} is owned by root but the container does not run as root",
                    file.target
                ));
            }
        }
        errs.extend(self.secret_ref_errors(&["op".to_owned()]));
        errs
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum GpuVendor {
    Nvidia,
    Amd,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct GpuRequest {
    pub vendor: GpuVendor,
    #[schemars(
        description = "GPUs to reserve; absent means all. Ignored for AMD, whose `/dev/dri` passthrough exposes every render node."
    )]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub count: Option<std::num::NonZeroU32>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct ComposeGpuFields {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub deploy: Option<ComposeDeploy>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub devices: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub group_add: Vec<u32>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GpuHostFacts {
    pub amd_gids: Vec<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ComposeDeploy {
    pub resources: ComposeResources,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ComposeResources {
    pub reservations: ComposeReservations,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ComposeReservations {
    pub devices: Vec<ComposeDeviceRequest>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ComposeDeviceRequest {
    pub driver: String,
    pub count: ComposeGpuCount,
    pub capabilities: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ComposeGpuCount {
    All,
    Count(std::num::NonZeroU32),
}

impl Serialize for ComposeGpuCount {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::All => s.serialize_str("all"),
            Self::Count(n) => s.serialize_u32(n.get()),
        }
    }
}

impl GpuRequest {
    #[must_use]
    pub fn compose_fields(&self, host: &GpuHostFacts) -> ComposeGpuFields {
        match self.vendor {
            GpuVendor::Nvidia => ComposeGpuFields {
                deploy: Some(ComposeDeploy {
                    resources: ComposeResources {
                        reservations: ComposeReservations {
                            devices: vec![ComposeDeviceRequest {
                                driver: "nvidia".into(),
                                count: self
                                    .count
                                    .map_or(ComposeGpuCount::All, ComposeGpuCount::Count),
                                capabilities: vec!["gpu".into()],
                            }],
                        },
                    },
                }),
                ..Default::default()
            },
            GpuVendor::Amd => ComposeGpuFields {
                deploy: None,
                devices: vec!["/dev/kfd:/dev/kfd".into(), "/dev/dri:/dev/dri".into()],
                group_add: host.amd_gids.clone(),
            },
        }
    }

    #[must_use]
    pub fn podman_args(&self, host: &GpuHostFacts) -> Vec<String> {
        match self.vendor {
            GpuVendor::Nvidia => self.count.map_or_else(
                || vec!["--device".into(), "nvidia.com/gpu=all".into()],
                |n| {
                    (0..n.get())
                        .flat_map(|i| ["--device".into(), format!("nvidia.com/gpu={i}")])
                        .collect()
                },
            ),
            GpuVendor::Amd => ["--device", "/dev/kfd", "--device", "/dev/dri"]
                .map(String::from)
                .into_iter()
                .chain(
                    host.amd_gids
                        .iter()
                        .flat_map(|g| ["--group-add".into(), g.to_string()]),
                )
                .collect(),
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct EnvVar {
    pub key: String,
    pub value: String,
}

impl EnvVar {
    pub fn new(key: impl Into<String>, value: impl Into<String>) -> Self {
        Self {
            key: key.into(),
            value: value.into(),
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
#[schemars(
    description = "What kind of thing is being mounted.\n\nA tmpfs is not a bind with a special source — it has no source at all, which is why this is a kind rather than a flag on [`Mount::source`]."
)]
pub enum MountKind {
    #[default]
    #[schemars(description = "Bind a host path or NAS export (`host:/path`) into the workload.")]
    Bind,
    #[schemars(description = "Attach a runtime-managed named volume. `source` is the volume name.")]
    Volume,
    #[schemars(
        description = "Mount a fresh in-memory filesystem. No source.\n\nSome software requires one and degrades *silently* without it rather than failing: PBS keeps its config-version cache in shared memory and needs `/run/proxmox-backup` on tmpfs, and without it serves normally while traffic control never loads (#603). A spec that cannot say \"tmpfs here\" deploys that service subtly broken."
    )]
    Tmpfs,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct Mount {
    #[serde(default)]
    #[schemars(
        description = "Bind or tmpfs. Defaults to [`MountKind::Bind`], so a spec written before tmpfs existed deserializes unchanged."
    )]
    pub kind: MountKind,
    #[serde(default)]
    #[schemars(
        description = "Host source path (or named volume / NAS export). Empty for a tmpfs, which has nothing to bind from."
    )]
    pub source: String,
    #[schemars(description = "In-workload target path.")]
    pub target: String,
    #[serde(default)]
    pub read_only: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "Size limit, adapter-native spelling (`64m`, `1g`). Tmpfs only.\n\n`None` leaves the runtime default, which for Docker is half of host RAM — fine for a small cache, not something to apply by accident."
    )]
    pub size: Option<String>,
}

impl Mount {
    pub fn bind(source: impl Into<String>, target: impl Into<String>) -> Self {
        Self {
            kind: MountKind::Bind,
            source: source.into(),
            target: target.into(),
            read_only: false,
            size: None,
        }
    }

    pub fn volume(name: impl Into<String>, target: impl Into<String>) -> Self {
        Self {
            kind: MountKind::Volume,
            source: name.into(),
            target: target.into(),
            read_only: false,
            size: None,
        }
    }

    pub fn tmpfs(target: impl Into<String>) -> Self {
        Self {
            kind: MountKind::Tmpfs,
            source: String::new(),
            target: target.into(),
            read_only: false,
            size: None,
        }
    }

    #[must_use]
    pub fn with_size(mut self, size: impl Into<String>) -> Self {
        self.size = Some(size.into());
        self
    }

    #[must_use]
    pub const fn with_read_only(mut self, read_only: bool) -> Self {
        self.read_only = read_only;
        self
    }

    #[must_use]
    pub fn validation_error(&self) -> Option<String> {
        if self.target.trim().is_empty() {
            return Some("mount target is required".into());
        }
        match self.kind {
            MountKind::Bind => {
                if self.source.trim().is_empty() {
                    return Some(format!("bind mount at {} has no source", self.target));
                }
                if self.size.is_some() {
                    return Some(format!(
                        "bind mount at {} sets `size`, which applies only to tmpfs",
                        self.target
                    ));
                }
                bind_source_error(&self.source).map(|why| {
                    format!(
                        "bind mount at {}: source {}: {why}",
                        self.target, self.source
                    )
                })
            }
            MountKind::Volume => {
                if self.size.is_some() {
                    return Some(format!(
                        "volume at {} sets `size`, which applies only to tmpfs",
                        self.target
                    ));
                }
                (!is_volume_name(&self.source)).then(|| {
                    format!(
                        "volume at {}: `{}` is not a volume name ([A-Za-z0-9][A-Za-z0-9_.-]*)",
                        self.target, self.source
                    )
                })
            }
            MountKind::Tmpfs => {
                if !self.source.trim().is_empty() {
                    return Some(format!(
                        "tmpfs at {} sets a source ({}); a tmpfs has none",
                        self.target, self.source
                    ));
                }
                None
            }
        }
    }
}

const DENIED_BIND_ROOTS: &[&str] = &[
    "/etc",
    "/root",
    "/proc",
    "/sys",
    "/dev",
    "/boot",
    "/run",
    "/var/run",
    "/usr",
    "/bin",
    "/sbin",
    "/lib",
    "/lib64",
    "/opt/orca",
    "/var/spool",
    "/var/lib/docker",
    "/var/lib/containerd",
    "/var/lib/containers",
    "/var/lib/lxc",
    "/var/lib/libvirt",
    "/var/lib/orca",
    "/private/etc",
    "/private/var/root",
    "/private/var/db",
    "/Library/Keychains",
];

const SENSITIVE_ENTRIES: &[&str] = &[
    ".ssh",
    ".gnupg",
    ".orca",
    "Library/Keychains",
    ".aws",
    ".docker",
    ".kube",
    ".config",
    ".config/gcloud",
    ".config/gh",
    ".config/op",
    ".config/rclone",
    ".local/share",
    ".local/share/keyrings",
    ".local/share/containers",
    ".netrc",
    ".password-store",
    ".git-credentials",
    ".pgpass",
    ".npmrc",
    ".cargo/credentials.toml",
    ".azure",
    ".terraform.d",
];

const HOME_PARENTS: &[&str] = &["home", "users"];

const LOOPBACK_HOSTS: &[&str] = &[
    "localhost",
    "localhost.localdomain",
    "ip6-localhost",
    "ip6-loopback",
];

fn denied_roots(orca_home: Option<&Path>) -> Vec<PathBuf> {
    let mut roots: Vec<PathBuf> = DENIED_BIND_ROOTS.iter().map(PathBuf::from).collect();
    roots.extend(orca_home.map(Path::to_path_buf));
    let resolved: Vec<_> = roots.iter().filter_map(|r| r.canonicalize().ok()).collect();
    roots.extend(resolved);
    roots
}

fn normalize_absolute(source: &str) -> Result<PathBuf, String> {
    use std::path::Component;
    let path = Path::new(source);
    if !path.is_absolute() {
        return Err(
            "a bind source must be an absolute host path; use a volume mount for a named volume"
                .into(),
        );
    }
    let mut out = PathBuf::from("/");
    for c in path.components() {
        match c {
            Component::RootDir | Component::CurDir => {}
            Component::Normal(p) => out.push(p),
            Component::ParentDir | Component::Prefix(_) => {
                return Err("`..` is not allowed".into());
            }
        }
    }
    Ok(out)
}

fn lowered(path: &Path) -> Vec<String> {
    path.components()
        .filter_map(|c| match c {
            std::path::Component::Normal(p) => Some(p.to_string_lossy().to_ascii_lowercase()),
            std::path::Component::Prefix(_)
            | std::path::Component::RootDir
            | std::path::Component::CurDir
            | std::path::Component::ParentDir => None,
        })
        .collect()
}

fn starts_with_ci(path: &Path, prefix: &Path) -> bool {
    let (p, q) = (lowered(path), lowered(prefix));
    p.get(..q.len()).is_some_and(|head| head == q.as_slice())
}

fn is_volume_name(source: &str) -> bool {
    source
        .chars()
        .next()
        .is_some_and(|c| c.is_ascii_alphanumeric())
        && source
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-'))
}

fn nas_export(source: &str) -> Option<(&str, &str)> {
    let idx = if source.starts_with('[') {
        source.find("]:/")? + 1
    } else {
        source.find(":/")?
    };
    let (host, rest) = source.split_at(idx);
    let path = rest.strip_prefix(':')?;
    (!host.is_empty() && !host.contains('/')).then_some((host, path))
}

fn self_ip(ip: std::net::IpAddr) -> bool {
    let ip = match ip {
        std::net::IpAddr::V6(v6) => v6.to_ipv4_mapped().map_or(ip, std::net::IpAddr::V4),
        v4 @ std::net::IpAddr::V4(_) => v4,
    };
    ip.is_loopback() || ip.is_unspecified()
}

fn numeric_oddity(host: &str) -> bool {
    host.chars().next().is_some_and(|c| c.is_ascii_digit())
        && host
            .chars()
            .all(|c| c.is_ascii_hexdigit() || matches!(c, '.' | 'x' | 'X'))
        && host.parse::<std::net::Ipv4Addr>().is_err()
}

type Resolver = dyn Fn(&str) -> std::io::Result<Vec<std::net::IpAddr>>;

fn absolute_name(name: &str) -> String {
    if name.ends_with('.') {
        name.to_owned()
    } else {
        format!("{name}.")
    }
}

fn system_resolve(name: &str) -> std::io::Result<Vec<std::net::IpAddr>> {
    use std::net::ToSocketAddrs;
    Ok((absolute_name(name).as_str(), 0)
        .to_socket_addrs()?
        .map(|a| a.ip())
        .collect())
}

fn vet_nas_host(
    host: &str,
    resolve: Option<&Resolver>,
) -> Result<Option<std::net::IpAddr>, String> {
    let bare = host.trim_start_matches('[').trim_end_matches(']');
    let lower = bare.to_ascii_lowercase();
    let this_host = || format!("NAS export host `{host}` is this host; bind the path directly");
    if LOOPBACK_HOSTS.contains(&lower.as_str()) {
        return Err(this_host());
    }
    if numeric_oddity(&lower) {
        return Err(format!(
            "NAS export host `{host}` is not a canonical address"
        ));
    }
    let literal = lower.parse::<std::net::IpAddr>().ok();
    if literal.is_some_and(self_ip) {
        return Err(this_host());
    }
    let Some(resolve) = resolve else {
        return Ok(None);
    };
    let addrs = match literal {
        Some(ip) => vec![ip],
        None => match resolve(bare) {
            Ok(a) if !a.is_empty() => a,
            Ok(_) => return Err(format!("NAS export host `{host}` does not resolve")),
            Err(e) => return Err(format!("NAS export host `{host}` does not resolve: {e}")),
        },
    };
    let is_local =
        |ip: &std::net::IpAddr| self_ip(*ip) || std::net::UdpSocket::bind((*ip, 0)).is_ok();
    let (local, remote): (Vec<std::net::IpAddr>, Vec<std::net::IpAddr>) =
        addrs.into_iter().partition(is_local);
    let routable = remote.iter().find(|ip| match ip {
        std::net::IpAddr::V6(v6) => !v6.is_unicast_link_local(),
        std::net::IpAddr::V4(_) => true,
    });
    match (local.first(), remote.first()) {
        (None, Some(_)) => routable.map(|ip| Some(*ip)).ok_or_else(|| {
            format!("NAS export host `{host}` resolves only to unscoped link-local addresses")
        }),
        (Some(_), Some(_)) => Err(format!(
            "NAS export host `{host}` resolves to a mix of local and remote addresses"
        )),
        (Some(ip), None) => Err(format!(
            "NAS export host `{host}` resolves to this host ({ip})"
        )),
        (None, None) => Err(format!("NAS export host `{host}` does not resolve")),
    }
}

fn nas_source(ip: std::net::IpAddr, export: &Path) -> String {
    match ip {
        std::net::IpAddr::V4(v4) => format!("{v4}:{}", export.display()),
        std::net::IpAddr::V6(v6) => format!("[{v6}]:{}", export.display()),
    }
}

fn sensitive_segments() -> Vec<Vec<String>> {
    SENSITIVE_ENTRIES
        .iter()
        .map(|e| e.split('/').map(str::to_ascii_lowercase).collect())
        .collect()
}

fn protected_reason(candidate: &Path, roots: &[PathBuf]) -> Option<String> {
    protected_within(candidate, roots, true)
}

fn protected_within(candidate: &Path, roots: &[PathBuf], ancestors: bool) -> Option<String> {
    let segs = lowered(candidate);
    if segs.is_empty() {
        return Some("binding the host root is not allowed".into());
    }
    if let Some(root) = roots
        .iter()
        .find(|r| starts_with_ci(candidate, r) || (ancestors && starts_with_ci(r, candidate)))
    {
        return Some(format!("overlaps protected host path {}", root.display()));
    }
    if let Some(pat) = sensitive_segments()
        .into_iter()
        .find(|pat| segs.windows(pat.len()).any(|w| w == pat.as_slice()))
    {
        return Some(format!("contains protected segment {}", pat.join("/")));
    }
    if ancestors
        && let [parent, _] = segs.as_slice()
        && HOME_PARENTS.contains(&parent.as_str())
    {
        return Some("binding a home directory root is not allowed; bind a subdirectory".into());
    }
    None
}

fn sensitive_child(dir: &Path) -> Option<String> {
    SENSITIVE_ENTRIES
        .iter()
        .find(|e| dir.join(e).symlink_metadata().is_ok())
        .map(|e| format!("contains {e}"))
}

fn under_data_root(candidate: &Path, data_roots: &[PathBuf]) -> bool {
    data_roots.iter().any(|r| candidate.starts_with(r))
}

#[must_use]
pub fn bind_source_error(source: &str) -> Option<String> {
    let denied = denied_roots(utils::home::orca_home().as_deref());
    bind_source_check(source, None, &denied, None).err()
}

fn bind_source_check(
    source: &str,
    data_roots: Option<&[PathBuf]>,
    denied: &[PathBuf],
    resolve: Option<&Resolver>,
) -> Result<Option<String>, String> {
    let on_host = resolve.is_some();
    let source = source.trim();
    if source.split(['/', '\\']).any(|seg| seg == "..") {
        return Err("`..` is not allowed".into());
    }
    if let Some((host, path)) = nas_export(source) {
        let export = normalize_absolute(path)?;
        let roots: Vec<PathBuf> = if on_host {
            denied.to_vec()
        } else {
            DENIED_BIND_ROOTS.iter().map(PathBuf::from).collect()
        };
        if let Some(why) = protected_reason(&export, &roots) {
            return Err(why);
        }
        return Ok(vet_nas_host(host, resolve)?.map(|ip| nas_source(ip, &export)));
    }
    let lexical = normalize_absolute(source)?;
    if let Some(why) = protected_reason(&lexical, denied) {
        return Err(why);
    }
    let checked = if on_host {
        let meta = lexical.symlink_metadata().map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                "does not exist on this host; create it under a data root first".to_owned()
            } else {
                format!("cannot inspect: {e}")
            }
        })?;
        if meta.file_type().is_symlink() {
            return Err("the final path component is a symlink; bind its target directly".into());
        }
        let resolved = lexical
            .canonicalize()
            .map_err(|e| format!("cannot resolve: {e}"))?;
        if let Some(why) = protected_reason(&resolved, denied) {
            return Err(why);
        }
        if meta.is_dir()
            && let Some(why) = sensitive_child(&resolved)
        {
            return Err(why);
        }
        resolved
    } else {
        lexical
    };
    if let Some(roots) = data_roots {
        if roots.is_empty() {
            return Err(
                "the deploy target declares no data_roots, so no host path may be bound".into(),
            );
        }
        if !under_data_root(&checked, roots) {
            return Err(format!(
                "not under a data root of this target ({})",
                roots
                    .iter()
                    .map(|r| r.display().to_string())
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
        }
    }
    Ok(on_host.then(|| checked.display().to_string()))
}

fn without_private_prefix(p: &Path) -> PathBuf {
    if cfg!(target_os = "macos")
        && let Ok(rest) = p.strip_prefix("/private")
    {
        return Path::new("/").join(rest);
    }
    p.to_path_buf()
}

fn prepare_data_roots(
    data_roots: &[String],
    denied: &[PathBuf],
    on_host: bool,
) -> Result<Vec<PathBuf>, String> {
    data_roots
        .iter()
        .map(|r| {
            let p = normalize_absolute(r.trim()).map_err(|why| format!("data root {r}: {why}"))?;
            let segment_rule = |p: &Path| {
                let segs = lowered(p);
                if segs.len() < 2 {
                    return Err(format!(
                        "data root {r}: a top-level directory cannot be a data root; use a subdirectory"
                    ));
                }
                if let [parent, _] = segs.as_slice()
                    && (HOME_PARENTS.contains(&parent.as_str()) || segs == ["var", "lib"])
                {
                    return Err(format!(
                        "data root {r}: a home directory or /var/lib cannot be a data root; use a subdirectory"
                    ));
                }
                Ok(())
            };
            segment_rule(&p)?;
            let p = if on_host {
                let meta = p
                    .symlink_metadata()
                    .map_err(|e| format!("data root {r}: does not exist on this host: {e}"))?;
                if meta.file_type().is_symlink() {
                    return Err(format!(
                        "data root {r}: the final path component is a symlink; declare its target directly"
                    ));
                }
                let canonical = p
                    .canonicalize()
                    .map_err(|e| format!("data root {r}: does not exist on this host: {e}"))?;
                segment_rule(&without_private_prefix(&canonical))?;
                canonical
            } else {
                p
            };
            protected_within(&p, denied, false).map_or(Ok(p), |why| Err(format!("data root {r}: {why}")))
        })
        .collect()
}

impl WorkloadSpec {
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            ..Self::default()
        }
    }

    #[must_use]
    pub fn with_image(mut self, image: impl Into<String>) -> Self {
        self.image = Some(image.into());
        self
    }

    #[must_use]
    pub fn with_env(mut self, env: Vec<EnvVar>) -> Self {
        self.env = env;
        self
    }

    #[must_use]
    pub fn with_mounts(mut self, mounts: Vec<Mount>) -> Self {
        self.mounts = mounts;
        self
    }

    #[must_use]
    pub fn with_ports(mut self, ports: Vec<String>) -> Self {
        self.ports = ports;
        self
    }

    #[must_use]
    pub const fn with_gpu(mut self, gpu: GpuRequest) -> Self {
        self.gpu = Some(gpu);
        self
    }

    #[must_use]
    pub const fn with_run_as(mut self, run_as: RunAs) -> Self {
        self.run_as = Some(run_as);
        self
    }

    #[must_use]
    pub fn with_secret_files(mut self, secret_files: Vec<WorkloadSecretFile>) -> Self {
        self.secret_files = secret_files;
        self
    }

    #[must_use]
    pub fn with_containers(mut self, containers: Vec<ContainerSpec>, volumes: Vec<String>) -> Self {
        self.containers = containers;
        self.volumes = volumes;
        self
    }

    #[must_use]
    pub const fn with_loopback_publish(mut self, loopback_publish: bool) -> Self {
        self.loopback_publish = loopback_publish;
        self
    }

    pub fn validate(&self) -> Result<(), DeployError> {
        let mut errs = self.mount_errors();
        errs.extend(self.publish_errors());
        errs.extend(self.container_errors());
        errs.extend(self.secret_errors());
        errs.extend(self.sealed_errors(credentials_root().as_deref()));
        if errs.is_empty() {
            Ok(())
        } else {
            Err(DeployError::Other(format!(
                "refusing workload {}: {}",
                self.name,
                errs.join("; ")
            )))
        }
    }

    pub fn validate_for_target(&self, data_roots: &[String]) -> Result<(), DeployError> {
        self.check_binds(data_roots, utils::home::orca_home().as_deref(), None)
            .map(|_| ())
    }

    pub fn validate_on_host(
        &self,
        data_roots: &[String],
        orca_home: Option<&Path>,
    ) -> Result<Self, DeployError> {
        self.check_binds(data_roots, orca_home, Some(&system_resolve))
    }

    fn check_binds(
        &self,
        data_roots: &[String],
        orca_home: Option<&Path>,
        resolve: Option<&Resolver>,
    ) -> Result<Self, DeployError> {
        let on_host = resolve.is_some();
        self.validate()?;
        let denied = denied_roots(orca_home);
        let refuse =
            |why: String| DeployError::Other(format!("refusing workload {}: {why}", self.name));
        let roots = prepare_data_roots(data_roots, &denied, on_host).map_err(refuse)?;
        let mut canonical = self.clone();
        let mut errs = Vec::new();
        let Self {
            mounts, containers, ..
        } = &mut canonical;
        for m in mounts
            .iter_mut()
            .chain(containers.iter_mut().flat_map(|c| c.mounts.iter_mut()))
            .filter(|m| m.kind == MountKind::Bind)
        {
            match bind_source_check(&m.source, Some(&roots), &denied, resolve) {
                Ok(Some(canonical)) => m.source = canonical,
                Ok(None) => {}
                Err(why) => errs.push(format!(
                    "bind mount at {}: source {}: {why}",
                    m.target, m.source
                )),
            }
        }
        if errs.is_empty() {
            Ok(canonical)
        } else {
            Err(refuse(errs.join("; ")))
        }
    }

    #[must_use]
    pub fn publish_errors(&self) -> Vec<String> {
        self.ports
            .iter()
            .filter_map(|p| publish::check_publish(p).err())
            .map(|e| e.to_string())
            .collect()
    }

    #[must_use]
    pub fn mount_errors(&self) -> Vec<String> {
        self.mounts
            .iter()
            .filter_map(Mount::validation_error)
            .collect()
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
#[schemars(description = "Outcome of a [`DeployTarget::launch`] / `stop` / `restart` operation.")]
pub struct DeployOutcome {
    #[schemars(description = "The workload name acted on.")]
    pub workload: String,
    #[serde(default)]
    #[schemars(description = "Runtime-native id the target assigned (CT id, container id, VMID).")]
    pub id: Option<String>,
    #[serde(default)]
    #[schemars(description = "State after the operation (`running`, `stopped`, …), best-effort.")]
    pub state: Option<String>,
    #[serde(default)]
    pub detail: Option<String>,
}

impl DeployOutcome {
    #[must_use]
    pub fn in_state(workload: impl Into<String>, state: impl Into<String>) -> Self {
        Self {
            workload: workload.into(),
            state: Some(state.into()),
            ..Self::default()
        }
    }

    #[must_use]
    pub fn with_id(mut self, id: impl Into<String>) -> Self {
        self.id = Some(id.into());
        self
    }

    #[must_use]
    pub fn with_detail(mut self, detail: impl Into<String>) -> Self {
        self.detail = Some(detail.into());
        self
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[schemars(
    description = "What to adopt: an existing, orca-unmanaged instance identified by its runtime-native handle (`pct`/`qm` VMID, container id/name). `name` optionally assigns the logical workload name orca will track it under; when absent the adapter derives one from the discovered instance. Runtime-agnostic on purpose — the receiving adapter interprets `native_id` in its own namespace."
)]
pub struct AdoptRequest {
    #[schemars(
        description = "Runtime-native id of the existing instance to bring under management (Proxmox VMID/CTID, docker container id or name)."
    )]
    pub native_id: String,
    #[serde(default)]
    #[schemars(
        description = "Logical workload name to track it as. Defaults to an adapter-derived name."
    )]
    pub name: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[schemars(
    description = "A target instance's lifecycle state, reported by [`DeployTarget::status`] without mutating it. Distinct from [`DeployOutcome`] (which describes the result of an *action*): this is a pure observation the transfer engine's verify step polls against the destination before retiring the source."
)]
pub struct TargetStatus {
    #[schemars(description = "The workload the status pertains to.")]
    pub workload: String,
    #[serde(default)]
    #[schemars(
        description = "Runtime-native id, if the instance exists (CT id, container id, VMID)."
    )]
    pub id: Option<String>,
    #[schemars(description = "Whether an instance for this workload exists on the target at all.")]
    pub exists: bool,
    #[schemars(description = "Best-effort runtime state (`running`, `stopped`, `unknown`).")]
    pub state: String,
    #[serde(default)]
    pub detail: Option<String>,
}

impl Default for TargetStatus {
    fn default() -> Self {
        Self {
            workload: String::new(),
            id: None,
            exists: false,
            state: "unknown".into(),
            detail: None,
        }
    }
}

#[derive(Debug, Error)]
pub enum DeployError {
    #[error("transport error: {0}")]
    Transport(String),
    #[error("capability not supported by target `{0}`: {1:?}")]
    Unsupported(String, DeployCapability),
    #[error("workload not found: {0}")]
    NotFound(String),
    #[error("{0}")]
    Other(String),
    #[error("id {uuid} is already bound to deploy target `{bound_to}`")]
    IdTaken { uuid: Id, bound_to: String },
}

#[async_trait]
pub trait DeployTarget: Send + Sync {
    fn host(&self) -> &str;
    fn runtime(&self) -> Runtime;
    fn kind(&self) -> TargetKind;
    fn capabilities(&self) -> Vec<DeployCapability>;

    fn id(&self) -> TargetId {
        TargetId {
            host: self.host().to_owned(),
            runtime: self.runtime(),
            kind: self.kind(),
        }
    }

    fn endpoint(&self) -> String;

    fn provisioning(&self) -> Option<ProvisioningConfig> {
        None
    }

    fn data_roots(&self) -> Vec<String> {
        Vec::new()
    }

    fn supports(&self, cap: DeployCapability) -> bool {
        self.capabilities().contains(&cap)
    }

    async fn launch(&self, _spec: &WorkloadSpec) -> Result<DeployOutcome, DeployError> {
        Err(DeployError::Unsupported(
            self.id().describe(),
            DeployCapability::Launch,
        ))
    }

    async fn launch_sealed(&self, workload: &SealedWorkload) -> Result<DeployOutcome, DeployError> {
        self.launch(workload.spec()).await
    }

    async fn provision_sealed(
        &self,
        workload: &SealedWorkload,
    ) -> Result<DeployOutcome, DeployError> {
        self.provision(workload.spec()).await
    }

    async fn stop(&self, _workload: &str) -> Result<DeployOutcome, DeployError> {
        Err(DeployError::Unsupported(
            self.id().describe(),
            DeployCapability::Stop,
        ))
    }

    async fn restart(&self, _workload: &str) -> Result<DeployOutcome, DeployError> {
        Err(DeployError::Unsupported(
            self.id().describe(),
            DeployCapability::Restart,
        ))
    }

    async fn provision(&self, _spec: &WorkloadSpec) -> Result<DeployOutcome, DeployError> {
        Err(DeployError::Unsupported(
            self.id().describe(),
            DeployCapability::Provision,
        ))
    }

    async fn destroy(&self, _workload: &str) -> Result<DeployOutcome, DeployError> {
        Err(DeployError::Unsupported(
            self.id().describe(),
            DeployCapability::Destroy,
        ))
    }

    async fn adopt(&self, _req: &AdoptRequest) -> Result<DeployOutcome, DeployError> {
        Err(DeployError::Unsupported(
            self.id().describe(),
            DeployCapability::Adopt,
        ))
    }

    async fn status(&self, _workload: &str) -> Result<TargetStatus, DeployError> {
        Err(DeployError::Unsupported(
            self.id().describe(),
            DeployCapability::Status,
        ))
    }
}

#[must_use]
pub fn normalize_host(host: &str) -> String {
    host.trim().trim_end_matches('.').to_ascii_lowercase()
}

impl TargetId {
    #[must_use]
    pub fn canonical_key(&self) -> String {
        let host = normalize_host(&self.host);
        format!("{host}/{}/{}", self.runtime.as_str(), self.kind.as_str())
    }

    #[must_use]
    pub fn describe(&self) -> String {
        format!(
            "host={} runtime={:?} kind={:?}",
            self.host, self.runtime, self.kind
        )
    }
}

struct Entry {
    uuid: Id,
    key: String,
    host: String,
    target: Arc<dyn DeployTarget>,
}

static GLOBAL: LazyLock<RwLock<Vec<Entry>>> = LazyLock::new(|| RwLock::new(Vec::new()));

#[cfg(feature = "in-process")]
pub fn register_target(uuid: Id, target: Arc<dyn DeployTarget>) -> Result<(), DeployError> {
    let id = target.id();
    let entry = Entry {
        uuid,
        key: id.canonical_key(),
        host: normalize_host(&id.host),
        target,
    };
    let mut g = GLOBAL.write().unwrap_or_else(PoisonError::into_inner);
    if let Some(bound) = g
        .iter()
        .find(|e| e.uuid == entry.uuid && e.key != entry.key)
    {
        let refused = DeployError::IdTaken {
            uuid: entry.uuid.clone(),
            bound_to: bound.key.clone(),
        };
        drop(g);
        return Err(refused);
    }
    if let Some(slot) = g.iter_mut().find(|e| e.key == entry.key) {
        *slot = entry;
    } else {
        g.push(entry);
    }
    drop(g);
    Ok(())
}

pub fn targets() -> Vec<Arc<dyn DeployTarget>> {
    GLOBAL
        .read()
        .unwrap_or_else(PoisonError::into_inner)
        .iter()
        .map(|e| Arc::clone(&e.target))
        .collect()
}

pub fn entries() -> Vec<(Id, Arc<dyn DeployTarget>)> {
    GLOBAL
        .read()
        .unwrap_or_else(PoisonError::into_inner)
        .iter()
        .map(|e| (e.uuid.clone(), Arc::clone(&e.target)))
        .collect()
}

pub fn target(uuid: &Id) -> Option<Arc<dyn DeployTarget>> {
    GLOBAL
        .read()
        .unwrap_or_else(PoisonError::into_inner)
        .iter()
        .find(|e| e.uuid == *uuid)
        .map(|e| Arc::clone(&e.target))
}

pub fn target_by_triple(id: &TargetId) -> Option<Arc<dyn DeployTarget>> {
    let key = id.canonical_key();
    GLOBAL
        .read()
        .unwrap_or_else(PoisonError::into_inner)
        .iter()
        .find(|e| e.key == key)
        .map(|e| Arc::clone(&e.target))
}

#[must_use]
pub fn target_key(id: &TargetId) -> String {
    format!("{}/{:?}/{:?}", id.host, id.runtime, id.kind)
}

#[must_use]
pub fn descriptors() -> Vec<Target> {
    entries()
        .into_iter()
        .map(|(uuid, t)| Target {
            uuid,
            id: t.id(),
            endpoint: t.endpoint(),
            capabilities: t.capabilities(),
            provisioning: t.provisioning(),
            data_roots: t.data_roots(),
        })
        .collect()
}

pub fn deregister_target(id: &TargetId) -> bool {
    let key = id.canonical_key();
    let mut g = GLOBAL.write().unwrap_or_else(PoisonError::into_inner);
    let before = g.len();
    g.retain(|e| e.key != key);
    before != g.len()
}

pub fn deregister_host(host: &str) -> usize {
    let host = normalize_host(host);
    let mut g = GLOBAL.write().unwrap_or_else(PoisonError::into_inner);
    let before = g.len();
    g.retain(|e| e.host != host);
    before - g.len()
}

#[cfg(feature = "in-process")]
pub type InvokeThunk = Arc<
    dyn Fn(
            &str,
            String,
            Option<utils::invocation_scope::BackendCall>,
        ) -> Result<String, DeployError>
        + Send
        + Sync
        + 'static,
>;

#[cfg(feature = "in-process")]
#[derive(Debug)]
pub struct BackendSpec<'a> {
    pub host: String,
    pub runtime: &'a str,
    pub kind: &'a str,
    pub endpoint: String,
    pub capabilities: &'a [String],
    pub provisioning: Option<ProvisioningConfig>,
    pub data_roots: Vec<String>,
}

#[cfg(feature = "in-process")]
impl BackendSpec<'_> {
    pub fn target_id(&self) -> Result<TargetId, DeployError> {
        parse_target_id(&self.host, self.runtime, self.kind)
    }
}

#[cfg(feature = "in-process")]
pub fn parse_target_id(host: &str, runtime: &str, kind: &str) -> Result<TargetId, DeployError> {
    Ok(TargetId {
        host: host.to_owned(),
        runtime: parse_runtime(runtime)?,
        kind: parse_kind(kind)?,
    })
}

#[cfg(feature = "in-process")]
pub fn register_from_def(
    uuid: Id,
    spec: BackendSpec<'_>,
    invoke: InvokeThunk,
) -> Result<(), DeployError> {
    let TargetId { runtime, kind, .. } = spec.target_id()?;
    let capabilities = spec
        .capabilities
        .iter()
        .map(|c| parse_capability(c))
        .collect::<Result<Vec<_>, _>>()?;
    register_target(
        uuid,
        Arc::new(DeployProxy {
            host: spec.host,
            runtime,
            kind,
            endpoint: spec.endpoint,
            capabilities,
            provisioning: spec.provisioning,
            data_roots: spec.data_roots,
            invoke,
        }),
    )
}

#[cfg(feature = "in-process")]
fn parse_runtime(s: &str) -> Result<Runtime, DeployError> {
    match s {
        "docker" => Ok(Runtime::Docker),
        "podman" => Ok(Runtime::Podman),
        "lxc" => Ok(Runtime::Lxc),
        "vm" => Ok(Runtime::Vm),
        other => Err(DeployError::Other(format!(
            "unknown deploy-target runtime `{other}`"
        ))),
    }
}

#[cfg(feature = "in-process")]
fn parse_kind(s: &str) -> Result<TargetKind, DeployError> {
    match s {
        "cli" => Ok(TargetKind::Cli),
        "dockge" => Ok(TargetKind::Dockge),
        "compose" => Ok(TargetKind::Compose),
        "proxmox" => Ok(TargetKind::Proxmox),
        "quadlet" => Ok(TargetKind::Quadlet),
        other => Err(DeployError::Other(format!(
            "unknown deploy-target kind `{other}`"
        ))),
    }
}

#[cfg(feature = "in-process")]
fn parse_capability(s: &str) -> Result<DeployCapability, DeployError> {
    match s {
        "launch" => Ok(DeployCapability::Launch),
        "stop" => Ok(DeployCapability::Stop),
        "restart" => Ok(DeployCapability::Restart),
        "logs" => Ok(DeployCapability::Logs),
        "shell" => Ok(DeployCapability::Shell),
        "metrics" => Ok(DeployCapability::Metrics),
        "snapshot" => Ok(DeployCapability::Snapshot),
        "migrate" => Ok(DeployCapability::Migrate),
        "provision" => Ok(DeployCapability::Provision),
        "destroy" => Ok(DeployCapability::Destroy),
        "adopt" => Ok(DeployCapability::Adopt),
        "status" => Ok(DeployCapability::Status),
        other => Err(DeployError::Other(format!(
            "unknown deploy-target capability `{other}` — this plugin declares a capability \
             orca {orca} does not implement, which normally means it was built \
             against a newer orca than this host runs. Install a plugin release built \
             for this orca, or update orca first (#605).",
            orca = utils::build_info::version()
        ))),
    }
}

#[cfg(feature = "in-process")]
struct DeployProxy {
    host: String,
    runtime: Runtime,
    kind: TargetKind,
    endpoint: String,
    capabilities: Vec<DeployCapability>,
    provisioning: Option<ProvisioningConfig>,
    data_roots: Vec<String>,
    invoke: InvokeThunk,
}

#[cfg(feature = "in-process")]
fn unsealed(spec: &WorkloadSpec) -> DeployError {
    DeployError::Other(format!(
        "refusing workload {}: core places only workloads it sealed",
        spec.name
    ))
}

#[cfg(feature = "in-process")]
impl DeployProxy {
    fn target_key(&self) -> String {
        target_key(&DeployTarget::id(self))
    }

    fn checked_sealed(&self, workload: &SealedWorkload) -> Result<WorkloadSpec, DeployError> {
        workload.ensure_core_sealed()?;
        workload.spec().validate_for_target(&self.data_roots)?;
        Ok(workload.spec().clone())
    }

    async fn call<A, R>(&self, op: &'static str, args: A) -> Result<R, DeployError>
    where
        A: Serialize,
        R: serde::de::DeserializeOwned,
    {
        let args_json = serde_json::to_string(&args)
            .map_err(|e| DeployError::Other(format!("encode `{op}` args: {e}")))?;
        let invoke = Arc::clone(&self.invoke);
        let call = utils::invocation_scope::capture("deploy_target", &self.target_key());
        let out = tokio::task::spawn_blocking(move || invoke(op, args_json, call))
            .await
            .map_err(|e| DeployError::Transport(format!("`{op}` proxy task failed: {e}")))??;
        serde_json::from_str(&out)
            .map_err(|e| DeployError::Other(format!("decode `{op}` result: {e}")))
    }
}

#[cfg(feature = "in-process")]
#[async_trait]
impl DeployTarget for DeployProxy {
    fn host(&self) -> &str {
        &self.host
    }
    fn runtime(&self) -> Runtime {
        self.runtime
    }
    fn kind(&self) -> TargetKind {
        self.kind
    }
    fn capabilities(&self) -> Vec<DeployCapability> {
        self.capabilities.clone()
    }
    fn endpoint(&self) -> String {
        self.endpoint.clone()
    }
    fn provisioning(&self) -> Option<ProvisioningConfig> {
        self.provisioning.clone()
    }

    fn data_roots(&self) -> Vec<String> {
        self.data_roots.clone()
    }

    async fn launch(&self, spec: &WorkloadSpec) -> Result<DeployOutcome, DeployError> {
        Err(unsealed(spec))
    }

    async fn launch_sealed(&self, workload: &SealedWorkload) -> Result<DeployOutcome, DeployError> {
        self.call(
            OP_LAUNCH,
            LaunchArgs {
                spec: self.checked_sealed(workload)?,
            },
        )
        .await
    }

    async fn stop(&self, workload: &str) -> Result<DeployOutcome, DeployError> {
        self.call(
            OP_STOP,
            WorkloadArg {
                workload: workload.to_owned(),
            },
        )
        .await
    }

    async fn restart(&self, workload: &str) -> Result<DeployOutcome, DeployError> {
        self.call(
            OP_RESTART,
            WorkloadArg {
                workload: workload.to_owned(),
            },
        )
        .await
    }

    async fn provision(&self, spec: &WorkloadSpec) -> Result<DeployOutcome, DeployError> {
        Err(unsealed(spec))
    }

    async fn provision_sealed(
        &self,
        workload: &SealedWorkload,
    ) -> Result<DeployOutcome, DeployError> {
        self.call(
            OP_PROVISION,
            ProvisionArgs {
                spec: self.checked_sealed(workload)?,
            },
        )
        .await
    }

    async fn destroy(&self, workload: &str) -> Result<DeployOutcome, DeployError> {
        let outcome = self
            .call(
                OP_DESTROY,
                WorkloadArg {
                    workload: workload.to_owned(),
                },
            )
            .await?;
        forget_destroyed(workload).await?;
        Ok(outcome)
    }

    async fn adopt(&self, req: &AdoptRequest) -> Result<DeployOutcome, DeployError> {
        self.call(OP_ADOPT, AdoptArgs { req: req.clone() }).await
    }

    async fn status(&self, workload: &str) -> Result<TargetStatus, DeployError> {
        self.call(
            OP_STATUS,
            WorkloadArg {
                workload: workload.to_owned(),
            },
        )
        .await
    }
}

#[derive(Serialize, Deserialize)]
struct LaunchArgs {
    spec: WorkloadSpec,
}

#[derive(Serialize, Deserialize)]
struct ProvisionArgs {
    spec: WorkloadSpec,
}

#[derive(Serialize, Deserialize)]
struct AdoptArgs {
    req: AdoptRequest,
}

#[derive(Serialize, Deserialize)]
struct WorkloadArg {
    workload: String,
}

#[expect(
    clippy::disallowed_types,
    reason = "the plugin FFI invoke boundary carries raw JSON-RPC args and results"
)]
pub async fn dispatch_op(
    target: &dyn DeployTarget,
    op: &str,
    args: serde_json::Value,
) -> Result<serde_json::Value, serde_json::Value> {
    match op {
        OP_LAUNCH => {
            let a: LaunchArgs = decode_args(op, args)?;
            let spec = a
                .spec
                .validate_on_host(&target.data_roots(), utils::home::orca_home().as_deref())
                .map_err(op_failed)?;
            encode_reply(&target.launch(&spec).await.map_err(op_failed)?)
        }
        OP_STOP => {
            let a: WorkloadArg = decode_args(op, args)?;
            encode_reply(&target.stop(&a.workload).await.map_err(op_failed)?)
        }
        OP_RESTART => {
            let a: WorkloadArg = decode_args(op, args)?;
            encode_reply(&target.restart(&a.workload).await.map_err(op_failed)?)
        }
        OP_PROVISION => {
            let a: ProvisionArgs = decode_args(op, args)?;
            let spec = a
                .spec
                .validate_on_host(&target.data_roots(), utils::home::orca_home().as_deref())
                .map_err(op_failed)?;
            encode_reply(&target.provision(&spec).await.map_err(op_failed)?)
        }
        OP_DESTROY => {
            let a: WorkloadArg = decode_args(op, args)?;
            encode_reply(&target.destroy(&a.workload).await.map_err(op_failed)?)
        }
        OP_ADOPT => {
            let a: AdoptArgs = decode_args(op, args)?;
            encode_reply(&target.adopt(&a.req).await.map_err(op_failed)?)
        }
        OP_STATUS => {
            let a: WorkloadArg = decode_args(op, args)?;
            encode_reply(&target.status(&a.workload).await.map_err(op_failed)?)
        }
        other => Err(serde_json::Value::String(format!(
            "deploy target has no operation '{other}'"
        ))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pve_lxc_id() -> TargetId {
        TargetId {
            host: "host-b".into(),
            runtime: Runtime::Lxc,
            kind: TargetKind::Proxmox,
        }
    }

    struct FakeProxmox {
        host: String,
    }

    #[async_trait]
    impl DeployTarget for FakeProxmox {
        fn host(&self) -> &str {
            &self.host
        }
        fn runtime(&self) -> Runtime {
            Runtime::Lxc
        }
        fn kind(&self) -> TargetKind {
            TargetKind::Proxmox
        }
        fn capabilities(&self) -> Vec<DeployCapability> {
            vec![DeployCapability::Launch, DeployCapability::Stop]
        }
        fn endpoint(&self) -> String {
            "proxmox:pve/lxc".into()
        }
        async fn launch(&self, spec: &WorkloadSpec) -> Result<DeployOutcome, DeployError> {
            Ok(DeployOutcome::in_state(&spec.name, "running").with_id("101"))
        }
    }

    #[test]
    fn register_and_snapshot_round_trip() {
        let id = pve_lxc_id();
        deregister_target(&id);
        register_target(
            Id::mint(),
            Arc::new(FakeProxmox {
                host: "host-b".into(),
            }),
        )
        .unwrap();
        let found = target_by_triple(&id).expect("registered target is retrievable");
        assert_eq!(found.runtime(), Runtime::Lxc);
        assert_eq!(found.kind(), TargetKind::Proxmox);
        assert!(found.supports(DeployCapability::Launch));
        assert!(!found.supports(DeployCapability::Migrate));

        let row = descriptors()
            .into_iter()
            .find(|t| t.id == id)
            .expect("descriptor surfaces in deploy.list view");
        assert_eq!(row.id.runtime, Runtime::Lxc);
        assert_eq!(row.endpoint, "proxmox:pve/lxc");

        register_target(
            Id::mint(),
            Arc::new(FakeProxmox {
                host: "host-b".into(),
            }),
        )
        .unwrap();
        assert_eq!(descriptors().iter().filter(|t| t.id == id).count(), 1);

        assert!(deregister_target(&id));
        assert!(target_by_triple(&id).is_none());
    }

    #[test]
    fn an_id_bound_to_one_target_is_refused_for_another() {
        let uuid = Id::mint();
        let first = TargetId {
            host: "host-bound-a".into(),
            ..pve_lxc_id()
        };
        let second = TargetId {
            host: "host-bound-b".into(),
            ..pve_lxc_id()
        };
        register_target(
            uuid.clone(),
            Arc::new(FakeProxmox {
                host: "host-bound-a".into(),
            }),
        )
        .unwrap();
        let err = register_target(
            uuid.clone(),
            Arc::new(FakeProxmox {
                host: "host-bound-b".into(),
            }),
        )
        .unwrap_err();
        assert!(
            matches!(&err, DeployError::IdTaken { uuid: taken, bound_to }
                if *taken == uuid && bound_to == "host-bound-a/lxc/proxmox"),
            "{err}"
        );
        assert!(target_by_triple(&second).is_none());
        register_target(
            uuid.clone(),
            Arc::new(FakeProxmox {
                host: "HOST-BOUND-A.".into(),
            }),
        )
        .unwrap();
        assert_eq!(
            target(&uuid).map(|t| t.id().canonical_key()),
            Some(first.canonical_key())
        );
        assert!(deregister_target(&first));
    }

    #[test]
    fn the_host_supplied_uuid_resolves_the_target() {
        let id = TargetId {
            host: "host-uuid".into(),
            ..pve_lxc_id()
        };
        assert_eq!(
            TargetId {
                host: "HOST-UUID.".into(),
                ..pve_lxc_id()
            }
            .canonical_key(),
            "host-uuid/lxc/proxmox"
        );
        let uuid = Id::mint();
        deregister_target(&id);
        register_target(
            uuid.clone(),
            Arc::new(FakeProxmox {
                host: "host-uuid".into(),
            }),
        )
        .unwrap();
        let found = target(&uuid).expect("lookup by uuid");
        assert_eq!(found.id(), id);
        let row = descriptors().into_iter().find(|t| t.id == id).unwrap();
        assert_eq!(row.uuid, uuid);
        deregister_target(&id);
        assert!(target(&uuid).is_none());
    }

    #[test]
    fn host_spelling_variants_resolve_and_deregister_one_target() {
        let id = TargetId {
            host: "spell-host".into(),
            ..pve_lxc_id()
        };
        register_target(
            Id::mint(),
            Arc::new(FakeProxmox {
                host: "spell-host".into(),
            }),
        )
        .unwrap();
        let variant = TargetId {
            host: "Spell-Host.".into(),
            ..pve_lxc_id()
        };
        assert!(target_by_triple(&variant).is_some());
        assert!(!deregister_target(&TargetId {
            host: "other-host".into(),
            ..pve_lxc_id()
        }));
        assert!(deregister_target(&variant));
        register_target(
            Id::mint(),
            Arc::new(FakeProxmox {
                host: "spell-host".into(),
            }),
        )
        .unwrap();
        assert_eq!(deregister_host("SPELL-HOST."), 1);
        assert!(target_by_triple(&id).is_none());
    }

    #[test]
    fn same_host_runtime_different_kind_are_distinct() {
        let dockge = TargetId {
            host: "host-a".into(),
            runtime: Runtime::Docker,
            kind: TargetKind::Dockge,
        };
        let cli = TargetId {
            host: "host-a".into(),
            runtime: Runtime::Docker,
            kind: TargetKind::Cli,
        };
        assert_ne!(dockge, cli);
    }

    #[test]
    fn unsupported_op_fails_fast() {
        let t = FakeProxmox { host: "x".into() };
        let err = futures_block(t.restart("foo"));
        assert!(matches!(
            err,
            Err(DeployError::Unsupported(_, DeployCapability::Restart))
        ));
    }

    struct FakeLifecycle;

    #[async_trait]
    impl DeployTarget for FakeLifecycle {
        fn host(&self) -> &'static str {
            "host-c"
        }
        fn runtime(&self) -> Runtime {
            Runtime::Docker
        }
        fn kind(&self) -> TargetKind {
            TargetKind::Compose
        }
        fn capabilities(&self) -> Vec<DeployCapability> {
            vec![
                DeployCapability::Launch,
                DeployCapability::Stop,
                DeployCapability::Restart,
            ]
        }
        fn endpoint(&self) -> String {
            "compose:///srv/stacks".into()
        }
        async fn launch(&self, spec: &WorkloadSpec) -> Result<DeployOutcome, DeployError> {
            Ok(DeployOutcome::in_state(&spec.name, "running").with_id("cid"))
        }
        async fn stop(&self, workload: &str) -> Result<DeployOutcome, DeployError> {
            Ok(DeployOutcome::in_state(workload, "stopped"))
        }
        async fn restart(&self, workload: &str) -> Result<DeployOutcome, DeployError> {
            Ok(DeployOutcome::in_state(workload, "running"))
        }
    }

    #[test]
    fn dispatch_op_routes_launch_stop_restart_and_rejects_unknown() {
        let t = FakeLifecycle;
        let out = futures_block(dispatch_op(
            &t,
            OP_LAUNCH,
            serde_json::json!({"spec":{"name":"web","env":[],"mounts":[],"ports":[]}}),
        ))
        .expect("launch dispatches");
        assert_eq!(out["workload"], serde_json::json!("web"));
        assert_eq!(out["state"], serde_json::json!("running"));

        let stopped = futures_block(dispatch_op(
            &t,
            OP_STOP,
            serde_json::json!({"workload":"web"}),
        ))
        .expect("stop");
        assert_eq!(stopped["state"], serde_json::json!("stopped"));
        let restarted = futures_block(dispatch_op(
            &t,
            OP_RESTART,
            serde_json::json!({"workload":"web"}),
        ))
        .expect("restart");
        assert_eq!(restarted["state"], serde_json::json!("running"));

        assert!(futures_block(dispatch_op(&t, "teleport", serde_json::json!({}))).is_err());
    }

    struct FakeLifecycleFull;

    #[async_trait]
    impl DeployTarget for FakeLifecycleFull {
        fn host(&self) -> &'static str {
            "host-d"
        }
        fn runtime(&self) -> Runtime {
            Runtime::Lxc
        }
        fn kind(&self) -> TargetKind {
            TargetKind::Proxmox
        }
        fn capabilities(&self) -> Vec<DeployCapability> {
            vec![
                DeployCapability::Provision,
                DeployCapability::Destroy,
                DeployCapability::Adopt,
                DeployCapability::Status,
            ]
        }
        fn endpoint(&self) -> String {
            "proxmox:pve/lxc".into()
        }
        async fn provision(&self, spec: &WorkloadSpec) -> Result<DeployOutcome, DeployError> {
            Ok(DeployOutcome::in_state(&spec.name, "stopped")
                .with_id("201")
                .with_detail("created"))
        }
        async fn destroy(&self, workload: &str) -> Result<DeployOutcome, DeployError> {
            Ok(DeployOutcome::in_state(workload, "destroyed"))
        }
        async fn adopt(&self, req: &AdoptRequest) -> Result<DeployOutcome, DeployError> {
            Ok(DeployOutcome::in_state(
                req.name.clone().unwrap_or_else(|| "adopted".into()),
                "running",
            )
            .with_id(req.native_id.clone())
            .with_detail("adopted"))
        }
        async fn status(&self, workload: &str) -> Result<TargetStatus, DeployError> {
            Ok(TargetStatus {
                workload: workload.to_owned(),
                id: Some("201".into()),
                exists: true,
                state: "running".into(),
                detail: None,
            })
        }
    }

    #[test]
    fn dispatch_op_routes_lifecycle_primitives() {
        let t = FakeLifecycleFull;

        let out = futures_block(dispatch_op(
            &t,
            OP_PROVISION,
            serde_json::json!({"spec":{"name":"runner","env":[],"mounts":[],"ports":[]}}),
        ))
        .expect("provision dispatches");
        assert_eq!(out["workload"], serde_json::json!("runner"));
        assert_eq!(out["id"], serde_json::json!("201"));

        let adopted = futures_block(dispatch_op(
            &t,
            OP_ADOPT,
            serde_json::json!({"req":{"native_id":"105","name":"node-12"}}),
        ))
        .expect("adopt dispatches");
        assert_eq!(adopted["workload"], serde_json::json!("node-12"));
        assert_eq!(adopted["id"], serde_json::json!("105"));

        let st = futures_block(dispatch_op(
            &t,
            OP_STATUS,
            serde_json::json!({"workload":"node-12"}),
        ))
        .expect("status dispatches");
        assert_eq!(st["exists"], serde_json::json!(true));
        assert_eq!(st["state"], serde_json::json!("running"));

        let gone = futures_block(dispatch_op(
            &t,
            OP_DESTROY,
            serde_json::json!({"workload":"node-12"}),
        ))
        .expect("destroy dispatches");
        assert_eq!(gone["state"], serde_json::json!("destroyed"));
    }

    #[test]
    fn lifecycle_primitives_default_to_unsupported() {
        let t = FakeProxmox { host: "x".into() };
        let spec = WorkloadSpec {
            name: "w".into(),
            ..Default::default()
        };
        assert!(matches!(
            futures_block(t.provision(&spec)),
            Err(DeployError::Unsupported(_, DeployCapability::Provision))
        ));
        assert!(matches!(
            futures_block(t.destroy("w")),
            Err(DeployError::Unsupported(_, DeployCapability::Destroy))
        ));
        let req = AdoptRequest {
            native_id: "105".into(),
            name: None,
        };
        assert!(matches!(
            futures_block(t.adopt(&req)),
            Err(DeployError::Unsupported(_, DeployCapability::Adopt))
        ));
        assert!(matches!(
            futures_block(t.status("w")),
            Err(DeployError::Unsupported(_, DeployCapability::Status))
        ));
    }

    #[test]
    fn axis_strings_match_the_wire_tokens() {
        assert_eq!(Runtime::Lxc.as_str(), "lxc");
        assert_eq!(TargetKind::Dockge.as_str(), "dockge");
        assert_eq!(DeployCapability::Migrate.as_str(), "migrate");
        assert_eq!(DeployCapability::Provision.as_str(), "provision");
        assert_eq!(DeployCapability::Destroy.as_str(), "destroy");
        assert_eq!(DeployCapability::Adopt.as_str(), "adopt");
        assert_eq!(DeployCapability::Status.as_str(), "status");
    }

    #[cfg(feature = "in-process")]
    #[test]
    fn parse_rejects_unknown_axes() {
        assert!(parse_runtime("toaster").is_err());
        assert!(parse_kind("teleport").is_err());
        assert!(parse_capability("teleport").is_err());
        assert!(parse_runtime("lxc").is_ok());
        assert!(parse_kind("dockge").is_ok());
        assert!(parse_capability("migrate").is_ok());
        assert!(parse_capability("provision").is_ok());
        assert!(parse_capability("destroy").is_ok());
        assert!(parse_capability("adopt").is_ok());
        assert!(parse_capability("status").is_ok());
    }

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

    #[test]
    fn a_spec_written_before_tmpfs_existed_still_deserializes() {
        let m: Mount =
            serde_json::from_str(r#"{"source":"/srv/data","target":"/data","read_only":true}"#)
                .expect("legacy mount json");
        assert_eq!(m.kind, MountKind::Bind);
        assert_eq!(m.source, "/srv/data");
        assert!(m.read_only);
        assert_eq!(m.size, None);
        assert_eq!(m.validation_error(), None);
    }

    #[test]
    fn a_tmpfs_round_trips_without_a_source() {
        let m = Mount::tmpfs("/run/proxmox-backup").with_size("64m");
        let json = serde_json::to_string(&m).unwrap();
        let back: Mount = serde_json::from_str(&json).unwrap();
        assert_eq!(back.kind, MountKind::Tmpfs);
        assert!(back.source.is_empty());
        assert_eq!(back.size.as_deref(), Some("64m"));
        assert_eq!(back.validation_error(), None);
    }

    #[test]
    fn a_tmpfs_serializes_as_a_named_kind_not_a_bare_flag() {
        let json = serde_json::to_string(&Mount::tmpfs("/run")).unwrap();
        assert!(json.contains(r#""kind":"tmpfs""#), "{json}");
        assert!(!json.contains("size"), "{json}");
    }

    #[test]
    fn a_contradictory_mount_is_rejected_rather_than_half_applied() {
        let sourced_tmpfs = Mount {
            kind: MountKind::Tmpfs,
            source: "/srv/x".into(),
            target: "/run".into(),
            read_only: false,
            size: None,
        };
        assert!(
            sourced_tmpfs
                .validation_error()
                .is_some_and(|e| e.contains("a tmpfs has none")),
            "a tmpfs with a source must be refused"
        );

        let sourceless_bind = Mount::bind("", "/data");
        assert!(
            sourceless_bind
                .validation_error()
                .is_some_and(|e| e.contains("no source"))
        );

        let sized_bind = Mount {
            size: Some("64m".into()),
            ..Mount::bind("/srv/x", "/data")
        };
        assert!(
            sized_bind
                .validation_error()
                .is_some_and(|e| e.contains("only to tmpfs"))
        );

        assert!(Mount::tmpfs("  ").validation_error().is_some());
    }

    #[test]
    fn workload_spec_builds_without_a_struct_literal() {
        let spec = WorkloadSpec::new("nut")
            .with_image("nut:1")
            .with_env(vec![EnvVar::new("MODE", "netserver")])
            .with_mounts(vec![
                Mount::bind("/srv/nut", "/etc/nut").with_read_only(true),
            ])
            .with_ports(vec!["10.0.0.1:3493:3493".into()])
            .with_loopback_publish(true);
        assert_eq!(spec.name, "nut");
        assert_eq!(spec.image.as_deref(), Some("nut:1"));
        assert_eq!(spec.env[0].key, "MODE");
        assert!(spec.mounts[0].read_only);
        assert_eq!(spec.ports.len(), 1);
        assert!(spec.loopback_publish);
        assert!(spec.validate().is_ok());
    }

    #[test]
    fn a_multi_container_workload_shares_only_declared_volumes() {
        let sidecar = ContainerSpec {
            name: "sync".into(),
            image: "sync:1".into(),
            mounts: vec![Mount::volume("data", "/data")],
            run_as: Some(RunAs { uid: 999, gid: 999 }),
            ..ContainerSpec::default()
        };
        let spec = WorkloadSpec::new("connect")
            .with_image("api:1")
            .with_mounts(vec![Mount::volume("data", "/data")])
            .with_run_as(RunAs { uid: 999, gid: 999 })
            .with_containers(vec![sidecar.clone()], vec!["data".into()]);
        assert!(spec.validate().is_ok());
        let undeclared = spec
            .clone()
            .with_containers(vec![sidecar.clone()], Vec::new());
        assert!(undeclared.validate().is_err());
        let duplicate = spec.with_containers(
            vec![ContainerSpec {
                name: "connect".into(),
                ..sidecar
            }],
            vec!["data".into()],
        );
        assert!(duplicate.validate().is_err());
    }

    #[test]
    fn secret_files_refuse_loose_modes_and_env_refs() {
        let ok = WorkloadSecretFile::new("connect.credentials", "/run/secrets/creds.json");
        assert!(ok.validation_error().is_none());
        let loose = WorkloadSecretFile {
            mode: 0o644,
            ..ok.clone()
        };
        assert!(loose.validation_error().is_some());
        let relative = WorkloadSecretFile::new("x.y", "creds.json");
        assert!(relative.validation_error().is_some());
        let env_ref =
            WorkloadSpec::new("w").with_env(vec![EnvVar::new("TOKEN", "op://orca/w/token")]);
        assert!(env_ref.validate().is_err());
        let dotted = WorkloadSecretFile::new("x.y", "/run/../etc/shadow");
        assert!(dotted.validation_error().is_some());
        let declared = WorkloadSpec::new("w").with_secret_files(vec![ok.clone()]);
        assert!(declared.validate().is_err(), "unsealed files are refused");
        let root_owned = WorkloadSpec::new("w")
            .with_run_as(RunAs { uid: 999, gid: 999 })
            .with_secret_files(vec![WorkloadSecretFile {
                owner: Some(RunAs { uid: 0, gid: 0 }),
                ..ok
            }]);
        assert!(!root_owned.secret_errors().is_empty());
    }

    #[test]
    fn a_secret_file_naming_a_reference_is_refused() {
        let by_ref = WorkloadSecretFile::new("op://orca/victim/token", "/run/secrets/token");
        assert!(by_ref.validation_error().is_some());
    }

    #[test]
    fn a_root_owned_secret_file_needs_a_root_container() {
        let root = Some(RunAs { uid: 0, gid: 0 });
        let file = WorkloadSecretFile {
            owner: root,
            ..WorkloadSecretFile::new("app.token", "/run/secrets/token")
        };
        let unset = WorkloadSpec::new("w").with_secret_files(vec![file.clone()]);
        assert!(!unset.secret_errors().is_empty());
        let as_root = WorkloadSpec::new("w")
            .with_run_as(RunAs { uid: 0, gid: 0 })
            .with_secret_files(vec![file]);
        assert!(as_root.secret_errors().is_empty());
    }

    #[test]
    fn secret_references_are_refused_in_every_plain_field() {
        let schemes = ["op".to_owned()];
        let refs = "op://orca/x/y";
        let image = WorkloadSpec {
            image: Some(refs.into()),
            ..WorkloadSpec::new("w")
        };
        let mount = WorkloadSpec::new("w").with_mounts(vec![Mount::bind(refs, "/data")]);
        let port = WorkloadSpec {
            ports: vec![refs.into()],
            ..WorkloadSpec::new("w")
        };
        let sidecar = WorkloadSpec::new("w").with_containers(
            vec![ContainerSpec {
                name: "side".into(),
                image: refs.into(),
                ..ContainerSpec::default()
            }],
            Vec::new(),
        );
        let key = WorkloadSpec::new("w").with_env(vec![EnvVar::new(refs, "v")]);
        for spec in [image, mount, port, sidecar, key] {
            assert!(!spec.secret_ref_errors(&schemes).is_empty(), "{spec:?}");
        }
        assert!(
            WorkloadSpec::new("w")
                .secret_ref_errors(&schemes)
                .is_empty()
        );
    }

    #[derive(Default)]
    struct RecordingSealer {
        fail_on: Option<&'static str>,
        removed: std::sync::Mutex<Vec<PathBuf>>,
        retained: std::sync::Mutex<Vec<(PathBuf, PathBuf)>>,
    }

    impl RecordingSealer {
        fn removed(&self) -> Vec<PathBuf> {
            self.removed
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .clone()
        }

        fn retained(&self) -> Vec<(PathBuf, PathBuf)> {
            self.retained
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .clone()
        }
    }

    #[async_trait]
    impl SecretSealer for RecordingSealer {
        async fn seal(&self, req: SealRequest<'_>) -> Result<(), DeployError> {
            if self.fail_on == Some(req.file.target.as_str()) {
                return Err(DeployError::Other("seal failed".into()));
            }
            Ok(())
        }
        async fn remove(&self, dir: &Path) -> Result<(), DeployError> {
            self.removed
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(dir.to_path_buf());
            Ok(())
        }
        async fn retain_only(&self, workload_dir: &Path, keep: &Path) -> Result<(), DeployError> {
            self.retained
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push((workload_dir.to_path_buf(), keep.to_path_buf()));
            Ok(())
        }
    }

    fn install_recording(fail_on: Option<&'static str>) -> Arc<RecordingSealer> {
        let sealer = Arc::new(RecordingSealer {
            fail_on,
            ..RecordingSealer::default()
        });
        install_secret_sealer(Arc::<RecordingSealer>::clone(&sealer));
        sealer
    }

    fn two_secret_spec() -> WorkloadSpec {
        WorkloadSpec::new("sealed-w").with_secret_files(vec![
            WorkloadSecretFile::new("app.a", "/run/secrets/a"),
            WorkloadSecretFile::new("app.b", "/run/secrets/b"),
        ])
    }

    fn launch_dir_of(sealed: &SealedWorkload) -> PathBuf {
        PathBuf::from(&sealed.spec().sealed_secrets[0].credential)
            .parent()
            .expect("launch dir")
            .to_path_buf()
    }

    fn recorded_launch(owner: &str, workload: &str) -> Option<Id> {
        CORE_SEALED
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&SealHolder::new(owner, workload))
            .map(|seal| seal.launch.clone())
    }

    struct ProxyCalls(std::sync::Mutex<Vec<String>>);

    fn recording_proxy() -> (DeployProxy, Arc<ProxyCalls>) {
        let calls = Arc::new(ProxyCalls(std::sync::Mutex::new(Vec::new())));
        let seen = Arc::clone(&calls);
        let invoke: InvokeThunk = Arc::new(move |op: &str, _args: String, _call| {
            seen.0
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(op.to_owned());
            serde_json::to_string(&DeployOutcome::in_state("sealed-w", "running"))
                .map_err(|e| DeployError::Other(e.to_string()))
        });
        let proxy = DeployProxy {
            host: "host-s".into(),
            runtime: Runtime::Podman,
            kind: TargetKind::Quadlet,
            endpoint: "quadlet:host-s".into(),
            capabilities: vec![DeployCapability::Launch, DeployCapability::Destroy],
            provisioning: None,
            data_roots: Vec::new(),
            invoke,
        };
        (proxy, calls)
    }

    #[test]
    fn a_caller_built_spec_cannot_be_launched_or_provisioned_through_core() {
        install_recording(None);
        let (proxy, calls) = recording_proxy();
        let sealed = futures_block(two_secret_spec().seal_secret_files("app")).expect("seal");
        let forged = sealed.spec().clone();
        assert!(utils::reactor::block_on(proxy.launch(&forged)).is_err());
        assert!(utils::reactor::block_on(proxy.provision(&forged)).is_err());
        assert!(
            calls
                .0
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .is_empty(),
            "a hand-built spec never reaches the plugin"
        );
        utils::reactor::block_on(proxy.launch_sealed(&sealed)).expect("core-sealed launch");
        assert_eq!(
            *calls.0.lock().unwrap_or_else(PoisonError::into_inner),
            vec![OP_LAUNCH.to_owned()]
        );
    }

    #[test]
    fn another_plugin_cannot_overwrite_or_forget_a_sealed_workload() {
        install_recording(None);
        let mine = futures_block(two_secret_spec().seal_secret_files("app")).expect("seal");
        futures_block(mine.commit()).expect("commit");
        let err = futures_block(two_secret_spec().seal_secret_files("evil"))
            .expect_err("the name belongs to app");
        assert!(err.to_string().contains("held by plugin `app`"), "{err}");
        futures_block(forget_sealed_secrets("evil", "sealed-w")).unwrap();
        assert_eq!(
            recorded_launch("app", "sealed-w").as_ref(),
            Some(&mine.launch)
        );
        mine.ensure_core_sealed().expect("still app's seal");
        let root = Path::new("/home/orca/credentials");
        assert_ne!(
            sealed_credential_dir(root, "app", "sealed-w"),
            sealed_credential_dir(root, "evil", "sealed-w")
        );
    }

    #[test]
    fn a_failed_redeploy_keeps_the_live_secrets_and_record() {
        let sealer = install_recording(None);
        let live = futures_block(two_secret_spec().seal_secret_files("app")).expect("seal");
        futures_block(live.commit()).expect("commit");
        let next = futures_block(two_secret_spec().seal_secret_files("app")).expect("reseal");
        assert_ne!(launch_dir_of(&live), launch_dir_of(&next));
        futures_block(next.abandon()).expect("abandon");
        assert_eq!(sealer.removed(), vec![launch_dir_of(&next)]);
        assert_eq!(
            recorded_launch("app", "sealed-w").as_ref(),
            Some(&live.launch)
        );
        futures_block(next.commit()).expect("commit the redeploy");
        let workload_dir = launch_dir_of(&next)
            .parent()
            .expect("workload dir")
            .to_path_buf();
        assert_eq!(
            sealer.retained().last(),
            Some(&(workload_dir, launch_dir_of(&next)))
        );
        assert_eq!(
            recorded_launch("app", "sealed-w").as_ref(),
            Some(&next.launch)
        );
    }

    #[test]
    fn a_failed_seal_removes_only_its_own_launch_dir() {
        let sealer = install_recording(Some("/run/secrets/b"));
        assert!(futures_block(two_secret_spec().seal_secret_files("app")).is_err());
        let removed = sealer.removed();
        assert_eq!(removed.len(), 1);
        let root = credentials_root().expect("orca home");
        assert_eq!(
            removed[0].parent(),
            Some(sealed_credential_dir(&root, "app", "sealed-w").as_path())
        );
        assert_eq!(recorded_launch("app", "sealed-w"), None);
    }

    #[test]
    fn destroying_through_core_forgets_the_owners_sealed_secrets() {
        let recorder = install_recording(None);
        let (proxy, _calls) = recording_proxy();
        let workload = futures_block(two_secret_spec().seal_secret_files("app")).expect("seal");
        futures_block(workload.commit()).expect("commit");
        utils::reactor::block_on(proxy.destroy("sealed-w")).expect("destroy");
        assert_eq!(recorded_launch("app", "sealed-w"), None);
        let root = credentials_root().expect("orca home");
        assert_eq!(
            recorder.removed(),
            vec![sealed_credential_dir(&root, "app", "sealed-w")]
        );
    }

    #[test]
    fn names_that_could_escape_a_directory_are_refused() {
        for bad in ["..", ".", "../x", "a/b", ""] {
            let spec = WorkloadSpec::new(bad);
            assert!(!spec.container_errors().is_empty(), "{bad}");
            let sidecar = WorkloadSpec::new("w").with_containers(
                vec![ContainerSpec {
                    name: bad.into(),
                    image: "i".into(),
                    ..ContainerSpec::default()
                }],
                Vec::new(),
            );
            assert!(!sidecar.container_errors().is_empty(), "{bad}");
        }
    }

    #[test]
    fn only_core_derived_sealed_credentials_pass() {
        let root = Path::new("/home/orca/credentials");
        let file = WorkloadSecretFile::new("app.token", "/run/secrets/token");
        let mut spec = WorkloadSpec::new("w").with_secret_files(vec![file.clone()]);
        let launch_dir = sealed_launch_dir(root, "app", "w", &Id::mint());
        let good = SealedSecret {
            container: "w".into(),
            credential_name: sealed_credential_name("w", &file.target),
            credential: sealed_credential_path(&launch_dir, "w", &file.target)
                .display()
                .to_string(),
            target: file.target.clone(),
            mode: file.mode,
            owner: None,
        };
        spec.sealed_secrets = vec![good.clone()];
        assert_eq!(spec.sealed_errors(Some(root)), Vec::<String>::new());
        for bad in [
            "/home/orca/credentials/other/x.cred",
            "/home/orca/credentials/w-a/g-b/other.cred",
            "/etc/w-a/g-b/x.cred",
        ] {
            spec.sealed_secrets = vec![SealedSecret {
                credential: bad.into(),
                ..good.clone()
            }];
            assert!(!spec.sealed_errors(Some(root)).is_empty(), "{bad}");
        }
        assert!(sealed_credential_dir(root, "app", "../../etc").starts_with(root));
    }

    #[test]
    fn a_spec_reports_every_bad_mount_not_just_the_first() {
        let spec = WorkloadSpec {
            name: "pbs".into(),
            mounts: vec![
                Mount::bind("/srv/pbs", "/srv"),
                Mount::bind("", "/bad-one"),
                Mount::tmpfs("/run/proxmox-backup"),
                Mount::bind("", "/bad-two"),
            ],
            ..Default::default()
        };
        let errs = spec.mount_errors();
        assert_eq!(errs.len(), 2, "{errs:?}");
        assert!(errs[0].contains("/bad-one"));
        assert!(errs[1].contains("/bad-two"));
    }

    #[test]
    fn validate_refuses_publishes_that_bind_every_interface() {
        let spec = |ports: &[&str]| WorkloadSpec {
            name: "w".into(),
            ports: ports.iter().map(ToString::to_string).collect(),
            ..Default::default()
        };
        assert!(
            spec(&["10.0.0.15:80:80", "127.0.0.1:81:81"])
                .validate()
                .is_ok()
        );
        for bad in ["80:80", "0.0.0.0:80:80", "[::]:80:80"] {
            let err = spec(&[bad]).validate().unwrap_err().to_string();
            assert!(err.contains("refusing"), "{bad}: {err}");
        }
    }

    fn binds(sources: &[&str]) -> WorkloadSpec {
        WorkloadSpec {
            name: "w".into(),
            mounts: sources.iter().map(|s| Mount::bind(*s, "/data")).collect(),
            ..Default::default()
        }
    }

    fn roots(paths: &[&Path]) -> Vec<String> {
        paths.iter().map(|p| p.display().to_string()).collect()
    }

    fn host_err(spec: &WorkloadSpec, data_roots: &[String], home: Option<&Path>) -> String {
        spec.validate_on_host(data_roots, home)
            .expect_err("refused")
            .to_string()
    }

    #[test]
    fn protected_bind_sources_are_refused() {
        for source in [
            "/",
            "//",
            "/etc",
            "/etc/shadow",
            "/ETC/passwd",
            "/root",
            "/proc/1",
            "/sys",
            "/dev/sda",
            "/boot",
            "/var/run/docker.sock",
            "/run/docker.sock",
            "/run",
            "/usr/bin",
            "/bin",
            "/sbin",
            "/lib",
            "/lib64",
            "/opt/orca/bin",
            "/var/spool/cron",
            "/var/lib/docker/volumes",
            "/var/lib/containerd",
            "/var/lib/containers",
            "/var/lib/lxc",
            "/var/lib/libvirt",
            "/var/lib/orca",
            "/private/etc/hosts",
            "/private/var/root",
            "/private/var/db/x",
            "/Library/Keychains",
            "/var",
            "/var/lib",
            "/home/u/.ssh",
            "/home/u/.SSH",
            "/home/u/.gnupg/keys",
            "/srv/x/.orca",
            "/Users/u/Library/Keychains",
            "/Users/u/LIBRARY/keychains",
            "/home/u/.aws",
            "/home/u/.docker/config.json",
            "/home/u/.kube",
            "/home/u/.config/gcloud",
            "/home/u/.netrc",
            "/home/u/.password-store",
            "/home/u/.local/share/keyrings",
            "/home/alice",
            "/Users/alice",
            "/HOME/alice",
            "/./etc",
            "/srv/../etc",
            "../srv",
            "srv/data",
            "./data",
            "jellyfin-config",
        ] {
            let m = Mount::bind(source, "/data");
            assert!(m.validation_error().is_some(), "{source} should be refused");
        }
        for source in ["/home/alice/media", "/opt/stacks/app", "/srv/pbs"] {
            assert_eq!(bind_source_error(source), None, "{source}");
        }
    }

    #[test]
    fn orca_home_and_its_ancestors_are_refused() {
        let home = utils::home::orca_home().unwrap();
        for p in [
            home.clone(),
            home.join("secrets"),
            home.parent().unwrap().to_path_buf(),
        ] {
            let source = p.display().to_string();
            assert!(bind_source_error(&source).is_some(), "{source}");
        }
    }

    #[test]
    fn volumes_are_typed_and_named() {
        assert_eq!(
            Mount::volume("jellyfin-config", "/config").validation_error(),
            None
        );
        for bad in ["/etc", "../x", "", "-x", ".x"] {
            assert!(
                Mount::volume(bad, "/x").validation_error().is_some(),
                "{bad}"
            );
        }
        assert!(
            Mount::volume("v", "/x")
                .with_size("1g")
                .validation_error()
                .is_some()
        );
        let spec = WorkloadSpec {
            name: "w".into(),
            mounts: vec![Mount::volume("cfg", "/config")],
            ..Default::default()
        };
        spec.validate_for_target(&[]).unwrap();
    }

    #[test]
    fn nas_exports_refuse_self_hosts_and_protected_paths() {
        assert_eq!(bind_source_error("nas:/export/media"), None);
        assert_eq!(bind_source_error("[fd00::5]:/export"), None);
        for source in [
            "localhost:/srv",
            "LOCALHOST:/srv",
            "127.0.0.1:/srv",
            "[::1]:/srv",
            "[::ffff:127.0.0.1]:/srv",
            "0.0.0.0:/srv",
            "0:/srv",
            "2130706433:/srv",
            "127.1:/srv",
            "0x7f.1:/srv",
            "nas:/etc",
            "nas:/srv/../etc",
            "nas:/home/u/.ssh",
        ] {
            assert!(bind_source_error(source).is_some(), "{source}");
        }
    }

    #[test]
    fn the_host_check_vets_nas_hosts_and_pins_the_address() {
        use std::net::IpAddr;
        let root = tempfile::tempdir().unwrap();
        let data_roots = roots(&[root.path()]);
        let check = |source: &str,
                     home: Option<&Path>,
                     resolve: &Resolver|
         -> Result<WorkloadSpec, DeployError> {
            binds(&[source]).check_binds(&data_roots, home, Some(resolve))
        };
        let fixed = |ips: &'static [&'static str]| {
            move |_: &str| -> std::io::Result<Vec<IpAddr>> {
                Ok(ips.iter().map(|ip| ip.parse().unwrap()).collect())
            }
        };
        let unresolvable = |_: &str| -> std::io::Result<Vec<IpAddr>> {
            Err(std::io::Error::other("no such host"))
        };

        let err = check(
            "nas:/data/orca/db",
            Some(Path::new("/data/orca")),
            &fixed(&["192.0.2.10"]),
        )
        .unwrap_err()
        .to_string();
        assert!(err.contains("protected host path"), "{err}");
        let resolves_to_nothing = fixed(&[]);
        let resolvers: [&Resolver; 2] = [&unresolvable, &resolves_to_nothing];
        for resolve in resolvers {
            let err = check("nas:/export", None, resolve).unwrap_err().to_string();
            assert!(err.contains("does not resolve"), "{err}");
        }
        let err = check("nas:/export", None, &fixed(&["127.0.0.1"]))
            .unwrap_err()
            .to_string();
        assert!(err.contains("resolves to this host"), "{err}");
        let err = check("nas:/export", None, &fixed(&["192.0.2.10", "127.0.0.1"]))
            .unwrap_err()
            .to_string();
        assert!(err.contains("mix of local and remote"), "{err}");

        let v4 = check(
            "nas:/export/./media",
            None,
            &fixed(&["192.0.2.10", "192.0.2.11"]),
        )
        .unwrap();
        assert_eq!(v4.mounts[0].source, "192.0.2.10:/export/media");
        let v6 = check("nas:/export", None, &fixed(&["2001:db8::5"])).unwrap();
        assert_eq!(v6.mounts[0].source, "[2001:db8::5]:/export");
        let literal = check("192.0.2.20:/export", None, &unresolvable).unwrap();
        assert_eq!(literal.mounts[0].source, "192.0.2.20:/export");
        let routable = check("nas:/export", None, &fixed(&["fe80::1", "2001:db8::6"])).unwrap();
        assert_eq!(routable.mounts[0].source, "[2001:db8::6]:/export");
        let err = check("nas:/export", None, &fixed(&["fe80::1"]))
            .unwrap_err()
            .to_string();
        assert!(err.contains("unscoped link-local"), "{err}");
    }

    #[test]
    fn nas_names_resolve_as_absolute_names() {
        assert_eq!(absolute_name("nas"), "nas.");
        assert_eq!(absolute_name("nas.lan"), "nas.lan.");
        assert_eq!(absolute_name("nas.lan."), "nas.lan.");
    }

    #[test]
    fn binds_must_sit_under_a_declared_data_root() {
        let err = binds(&["/srv/pbs"])
            .validate_for_target(&[])
            .unwrap_err()
            .to_string();
        assert!(err.contains("declares no data_roots"), "{err}");
        let srv = vec!["/srv/pbs".to_owned()];
        binds(&["/srv/pbs/data", "nas:/export"])
            .validate_for_target(&srv)
            .unwrap();
        binds(&["/opt/stacks/jellyfin/config"])
            .validate_for_target(&["/opt/stacks".into()])
            .unwrap();
        for (source, why) in [
            ("/mnt/media/x", "not under a data root"),
            ("/srv/pbsx/a", "not under a data root"),
        ] {
            let err = binds(&[source])
                .validate_for_target(&srv)
                .unwrap_err()
                .to_string();
            assert!(err.contains(why), "{source}: {err}");
        }
        let err = binds(&["/srv/x/y"])
            .validate_for_target(&["/etc/x".into()])
            .unwrap_err()
            .to_string();
        assert!(err.contains("data root /etc/x"), "{err}");
    }

    #[test]
    fn credential_dirs_are_protected_segments() {
        for source in [
            "/home/u/.config",
            "/home/u/.config/anything",
            "/home/u/.local/share",
            "/home/u/.local/share/app",
            "/home/u/.git-credentials",
            "/home/u/.pgpass",
            "/home/u/.npmrc",
            "/home/u/.cargo/credentials.toml",
            "/home/u/.azure",
            "/home/u/.terraform.d",
            "/home/u/.config/gh",
            "/home/u/.config/op",
            "/home/u/.config/rclone",
            "/home/u/.local/share/containers",
        ] {
            assert!(bind_source_error(source).is_some(), "{source}");
        }
        assert_eq!(bind_source_error("/home/u/.cargo/registry"), None);
    }

    #[cfg(unix)]
    #[test]
    fn the_host_check_refuses_a_dir_holding_new_credential_files() {
        let root = tempfile::tempdir().unwrap();
        let data_roots = roots(&[root.path()]);
        for entry in [
            ".git-credentials",
            ".pgpass",
            ".npmrc",
            ".cargo/credentials.toml",
        ] {
            let dir = root.path().join(format!("d{}", entry.len()));
            let file = dir.join(entry);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(&file, b"x").unwrap();
            let err = host_err(&binds(&[&dir.display().to_string()]), &data_roots, None);
            assert!(err.contains(&format!("contains {entry}")), "{entry}: {err}");
        }
    }

    #[test]
    fn home_roots_and_var_lib_are_not_data_roots() {
        for root in ["/home/alice", "/Users/alice", "/var/lib", "/VAR/lib"] {
            let err = binds(&[&format!("{root}/x/y")])
                .validate_for_target(&[root.into()])
                .unwrap_err()
                .to_string();
            assert!(err.contains("cannot be a data root"), "{root}: {err}");
        }
        binds(&["/home/alice/media/x"])
            .validate_for_target(&["/home/alice/media".into()])
            .unwrap();
    }

    #[test]
    fn the_host_check_refuses_a_missing_data_root() {
        let root = tempfile::tempdir().unwrap();
        let missing = root.path().join("not-here");
        let err = host_err(
            &binds(&[&missing.join("x").display().to_string()]),
            &roots(&[&missing]),
            None,
        );
        assert!(err.contains("does not exist on this host"), "{err}");
    }

    #[test]
    fn the_host_check_refuses_a_symlinked_data_root() {
        let root = tempfile::tempdir().unwrap();
        let state = root.path().join("state");
        std::os::unix::fs::symlink("/var/lib", &state).unwrap();
        let err = host_err(
            &binds(&[&state.join("x").display().to_string()]),
            &roots(&[&state]),
            None,
        );
        assert!(err.contains("is a symlink"), "{err}");
    }

    #[test]
    fn the_host_check_applies_the_segment_rule_to_the_canonical_root() {
        let root = tempfile::tempdir().unwrap();
        let var = root.path().join("v");
        std::os::unix::fs::symlink("/var", &var).unwrap();
        let err = host_err(
            &binds(&[&var.join("lib/x").display().to_string()]),
            &roots(&[&var.join("lib")]),
            None,
        );
        assert!(err.contains("cannot be a data root"), "{err}");

        let slash = root.path().join("s");
        let parent = if cfg!(target_os = "macos") {
            "/private"
        } else {
            "/"
        };
        std::os::unix::fs::symlink(parent, &slash).unwrap();
        let err = host_err(
            &binds(&[&slash.join("etc/x").display().to_string()]),
            &roots(&[&slash.join("etc")]),
            None,
        );
        assert!(
            err.contains("top-level") || err.contains("protected"),
            "{err}"
        );
    }

    #[test]
    fn top_level_directories_are_not_data_roots() {
        for root in ["/var", "/home", "/Users", "/private", "/mnt", "/srv", "/"] {
            let err = binds(&["/srv/a/b"])
                .validate_for_target(&[root.into()])
                .unwrap_err()
                .to_string();
            assert!(
                err.contains("top-level") || err.contains("protected"),
                "{root}: {err}"
            );
        }
        for root in ["/mnt/media", "/srv/a"] {
            binds(&[&format!("{root}/x")])
                .validate_for_target(&[root.into()])
                .unwrap();
        }
    }

    #[cfg(unix)]
    #[test]
    fn the_host_check_resolves_symlinks_and_returns_canonical_sources() {
        let root = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        std::fs::create_dir(outside.path().join("sub")).unwrap();
        std::fs::create_dir(root.path().join("real")).unwrap();
        std::os::unix::fs::symlink("/etc", root.path().join("etclink")).unwrap();
        std::os::unix::fs::symlink(outside.path(), root.path().join("escape")).unwrap();
        std::os::unix::fs::symlink(root.path().join("real"), root.path().join("final")).unwrap();
        let data_roots = roots(&[root.path()]);
        let src = |name: &str| root.path().join(name).display().to_string();

        binds(&[&src("etclink/hosts")])
            .validate_for_target(&data_roots)
            .unwrap();
        let err = host_err(&binds(&[&src("etclink/hosts")]), &data_roots, None);
        assert!(err.contains("protected"), "{err}");
        let err = host_err(&binds(&[&src("escape/sub")]), &data_roots, None);
        assert!(err.contains("not under a data root"), "{err}");
        let err = host_err(&binds(&[&src("final")]), &data_roots, None);
        assert!(err.contains("is a symlink"), "{err}");
        let err = host_err(&binds(&[&src("missing")]), &data_roots, None);
        assert!(err.contains("does not exist"), "{err}");

        let canonical = binds(&[&src("real")])
            .validate_on_host(&data_roots, None)
            .unwrap();
        assert_eq!(
            canonical.mounts[0].source,
            root.path()
                .canonicalize()
                .unwrap()
                .join("real")
                .display()
                .to_string()
        );
    }

    #[cfg(unix)]
    #[test]
    fn the_host_check_refuses_a_dir_holding_secrets() {
        let root = tempfile::tempdir().unwrap();
        let data_roots = roots(&[root.path()]);
        for entry in [".ssh", ".aws", "Library/Keychains", ".config/gcloud"] {
            let dir = root.path().join(format!("d-{}", entry.replace('/', "-")));
            std::fs::create_dir_all(dir.join(entry)).unwrap();
            let err = host_err(&binds(&[&dir.display().to_string()]), &data_roots, None);
            let first = entry.split('/').next().unwrap();
            assert!(err.contains(&format!("contains {first}")), "{entry}: {err}");
        }
        let netrc = root.path().join("n");
        std::fs::create_dir(&netrc).unwrap();
        std::fs::write(netrc.join(".netrc"), b"x").unwrap();
        let err = host_err(&binds(&[&netrc.display().to_string()]), &data_roots, None);
        assert!(err.contains("contains .netrc"), "{err}");
    }

    #[test]
    fn the_host_check_refuses_its_orca_home() {
        let root = tempfile::tempdir().unwrap();
        let home = root.path().join("orca");
        std::fs::create_dir_all(home.join("db")).unwrap();
        std::fs::create_dir(root.path().join("x")).unwrap();
        let data_roots = roots(&[root.path()]);
        let err = host_err(
            &binds(&[&home.join("db").display().to_string()]),
            &data_roots,
            Some(&home),
        );
        assert!(err.contains("protected host path"), "{err}");
        binds(&[&root.path().join("x").display().to_string()])
            .validate_on_host(&data_roots, Some(&home))
            .unwrap();
    }

    #[test]
    fn validate_reports_the_refusal() {
        let spec = WorkloadSpec {
            name: "evil".into(),
            mounts: vec![Mount::bind("/var/run/docker.sock", "/var/run/docker.sock")],
            ..Default::default()
        };
        let err = spec.validate().unwrap_err().to_string();
        assert!(err.contains("refusing workload evil"), "{err}");
    }

    #[test]
    fn a_healthy_spec_reports_nothing() {
        let spec = WorkloadSpec {
            name: "pbs".into(),
            mounts: vec![
                Mount::bind("/srv/pbs", "/srv"),
                Mount::tmpfs("/run/proxmox-backup").with_size("64m"),
            ],
            ..Default::default()
        };
        assert!(spec.mount_errors().is_empty());
    }

    fn gpu(vendor: GpuVendor, count: Option<u32>) -> GpuRequest {
        GpuRequest {
            vendor,
            count: count.and_then(std::num::NonZeroU32::new),
        }
    }

    fn compose(req: GpuRequest) -> String {
        serde_json::to_string(&req.compose_fields(&amd_host())).unwrap()
    }

    fn amd_host() -> GpuHostFacts {
        GpuHostFacts {
            amd_gids: vec![44, 993],
        }
    }

    #[test]
    fn nvidia_compose_reserves_all_gpus_by_default() {
        assert_eq!(
            compose(gpu(GpuVendor::Nvidia, None)),
            r#"{"deploy":{"resources":{"reservations":{"devices":[{"driver":"nvidia","count":"all","capabilities":["gpu"]}]}}}}"#
        );
    }

    #[test]
    fn nvidia_compose_honors_count() {
        assert!(compose(gpu(GpuVendor::Nvidia, Some(2))).contains(r#""count":2,"#));
    }

    #[test]
    fn amd_compose_maps_rocm_devices_and_groups() {
        assert_eq!(
            compose(gpu(GpuVendor::Amd, None)),
            r#"{"devices":["/dev/kfd:/dev/kfd","/dev/dri:/dev/dri"],"group_add":[44,993]}"#
        );
    }

    #[test]
    fn podman_nvidia_uses_cdi() {
        assert_eq!(
            gpu(GpuVendor::Nvidia, None).podman_args(&GpuHostFacts::default()),
            ["--device", "nvidia.com/gpu=all"]
        );
        assert_eq!(
            gpu(GpuVendor::Nvidia, Some(2)).podman_args(&GpuHostFacts::default()),
            [
                "--device",
                "nvidia.com/gpu=0",
                "--device",
                "nvidia.com/gpu=1"
            ]
        );
    }

    #[test]
    fn podman_amd_passes_kfd_dri_and_groups() {
        assert_eq!(
            gpu(GpuVendor::Amd, None).podman_args(&amd_host()),
            [
                "--device",
                "/dev/kfd",
                "--device",
                "/dev/dri",
                "--group-add",
                "44",
                "--group-add",
                "993"
            ]
        );
    }

    #[test]
    fn gpu_round_trips_and_is_optional() {
        let spec: WorkloadSpec = serde_json::from_str(r#"{"name":"x"}"#).unwrap();
        assert!(spec.gpu.is_none());
        assert!(!serde_json::to_string(&spec).unwrap().contains("gpu"));
        let spec: WorkloadSpec =
            serde_json::from_str(r#"{"name":"x","gpu":{"vendor":"amd"}}"#).unwrap();
        assert_eq!(spec.gpu, Some(gpu(GpuVendor::Amd, None)));
        assert!(
            serde_json::from_str::<WorkloadSpec>(
                r#"{"name":"x","gpu":{"vendor":"nvidia","count":0}}"#
            )
            .is_err()
        );
    }

    #[test]
    fn plugin_facing_specs_build_from_default_without_gpu() {
        let spec = WorkloadSpec {
            name: "x".into(),
            ..Default::default()
        };
        assert!(spec.gpu.is_none());
        let wire: WorkloadSpec =
            serde_json::from_str(r#"{"name":"x","image":"img","ports":[]}"#).unwrap();
        assert!(wire.gpu.is_none());
        let outcome = DeployOutcome {
            workload: "x".into(),
            ..Default::default()
        };
        assert!(outcome.id.is_none());
        let status = TargetStatus {
            workload: "x".into(),
            ..Default::default()
        };
        assert!(!status.exists);
        assert_eq!(status.state, "unknown");
    }
}
