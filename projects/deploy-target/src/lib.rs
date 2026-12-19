//! Generic deploy-target domain. One model, one adapter trait, one registry —
//! many targets (Proxmox VM/LXC, Docker, Dockge, Podman, a raw compose file).
//!
//! orca does not care *what kind* of runtime a target is; it cares that it can
//! place a workload somewhere and observe it. A plugin contributes a target
//! ("I can run workloads as LXC on this Proxmox node") plus the capabilities it
//! supports (launch/stop/logs/shell/migrate/…). Consumers (the `deploy.*`
//! tools, the future cross-runtime migration engine) iterate the registered
//! targets rather than reaching for `proxmox`/`docker`/`dockge` by name.
//!
//! Follows the same plug-in shape as `storage` and `notifications`: a
//! [`DeployTarget`] trait + a process-global registry every adapter registers
//! itself against at bootstrap, plus a JSON-proxy [`register_from_def`] path so
//! a subprocess plugin can contribute a target over the wire `invoke` boundary.

use async_trait::async_trait;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, RwLock};
use thiserror::Error;
use uuid::Uuid;

/// Typed, per-runtime provisioning profile a deploy target carries — the
/// placement + sizing "where/how", orthogonal to a [`WorkloadSpec`]'s "what".
/// The shape is core-owned and lives on the frozen wire contract so the same
/// value crosses the loader boundary on [`BackendDef`](plugin_abi::BackendDef)
/// and lands on the registered target unchanged; this crate re-exports it so a
/// consumer names one type, not two.
pub use plugin_abi::{ProvisioningConfig, ProxmoxProvisioning};

// ── Model ───────────────────────────────────────────────────────────────────
//
// A deploy target's identity is the COMPOSITE of three INDEPENDENT axes:
// `host` × `runtime` × `kind`. They are never flattened into a single
// hyphenated identifier — doing so would hardcode the combination and stop the
// same workload from being addressed as "this runtime, that host, the other
// management surface" independently. The registry keys on the discrete triple.
//
//   host    = the machine the workload runs on (a free-form name: `host-a`,
//             `host-b`, `host-e`, …; orca does not enumerate hosts).
//   runtime = what actually executes the workload (Docker/Podman/Lxc/Vm).
//   kind    = how orca provisions/manages it on that runtime (Dockge, a raw
//             compose file, Proxmox pct/qm, a podman quadlet, a plain CLI).
//
// So `host-a`+`docker`+`dockge` and `host-a`+`docker`+`cli` are two distinct
// targets that share a host and a runtime but differ in management kind.

/// Bare op names the deploy-target FFI boundary routes over. Single source of
/// truth shared by the host [`DeployProxy`] (which prepends the invoke prefix
/// when encoding a call) and the plugin-side [`dispatch_op`] (which decodes it) —
/// so the two halves can never drift on a literal.
pub const OP_LAUNCH: &str = "launch";
pub const OP_STOP: &str = "stop";
pub const OP_RESTART: &str = "restart";
/// Create the underlying target instance from a [`WorkloadSpec`] + the target's
/// [`ProvisioningConfig`] (a new LXC/VM/container). Distinct from `launch`:
/// provision *materializes* the instance; launch *starts* an already-realized
/// one. For a container target the two often coincide; for an LXC/VM they don't
/// (`pct create` vs `pct start`). This is the create-half of the transfer engine.
pub const OP_PROVISION: &str = "provision";
/// Tear the instance down (`pct destroy` / `qm destroy` / `docker rm`). The
/// retire-half of the transfer engine, run against the *source* once the
/// destination is verified healthy.
pub const OP_DESTROY: &str = "destroy";
/// Bring an existing, orca-unmanaged instance (a hand-built VM/LXC/container —
/// adopting an already-managed instance is a no-op that returns its state.
pub const OP_ADOPT: &str = "adopt";
/// Report the instance's current lifecycle state (`exists` + `running`/`stopped`)
/// without mutating it. The verify-half of the transfer engine polls this.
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
    /// Wire string for the descriptor's `runtime` axis — the inverse of
    /// `parse_runtime`. Kept next to the enum so the mapping has one source.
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
    /// Wire string for the descriptor's `kind` axis — the inverse of
    /// `parse_kind`. Kept next to the enum so the mapping has one source.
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
    /// Wire string for the descriptor's `capabilities` axis — the inverse of
    /// `parse_capability`. Kept next to the enum so the mapping has one source.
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
    #[serde(default)]
    pub uuid: Uuid,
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
        description = "Published ports (`ip:host_port:container_port[/proto]`). The bind address is mandatory; see [`utils::publish::check_publish`]."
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
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[schemars(
        description = "Host character devices to pass through (USB serial radios and the like). Container runtimes only."
    )]
    pub devices: Vec<Device>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "Numeric `uid:gid` to run as. Absent leaves the image's own user. Container runtimes only."
    )]
    pub user: Option<RunAs>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "Hard memory cap in bytes. Absent means uncapped. Container runtimes only; an LXC/VM is sized by its provisioning profile."
    )]
    pub memory_limit: Option<std::num::NonZeroU64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "How the runtime probes the workload's health. Absent leaves the image's own. Container runtimes only."
    )]
    pub healthcheck: Option<Healthcheck>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "Signal sent to stop the workload (`SIGINT`, `SIGQUIT`, `15`). Absent leaves the image's own. Container runtimes only."
    )]
    pub stop_signal: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Device {
    #[schemars(
        description = "Host character device under `/dev`. A stable `/dev/serial/by-id/…` link is preferred over `/dev/ttyUSB0`, whose number can move across reboots."
    )]
    pub source: String,
    #[schemars(description = "Path the device appears at inside the workload.")]
    pub target: String,
}

impl Device {
    pub fn new(source: impl Into<String>, target: impl Into<String>) -> Self {
        Self {
            source: source.into(),
            target: target.into(),
        }
    }

    #[must_use]
    pub fn validation_error(&self) -> Option<String> {
        device_path(&self.source)
            .err()
            .map(|why| format!("device {}: {why}", self.source))
            .or_else(|| {
                container_path_error(&self.target)
                    .map(|why| format!("device {} target {}: {why}", self.source, self.target))
            })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct RunAs {
    pub uid: u32,
    pub gid: u32,
}

impl std::fmt::Display for RunAs {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}:{}", self.uid, self.gid)
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Healthcheck {
    #[schemars(
        description = "Probe argv, executed directly without a shell. Exit status 0 means healthy."
    )]
    pub command: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub interval_secs: Option<std::num::NonZeroU32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_secs: Option<std::num::NonZeroU32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "Consecutive failures before the workload is unhealthy.")]
    pub retries: Option<std::num::NonZeroU32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "Grace period after start during which failures do not count.")]
    pub start_period_secs: Option<std::num::NonZeroU32>,
}

impl Healthcheck {
    #[must_use]
    pub fn validation_error(&self) -> Option<String> {
        self.command
            .first()
            .is_none_or(|program| program.trim().is_empty())
            .then(|| "healthcheck command is empty".into())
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
    /// Bind `source` into the workload at `target`.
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

    /// Mount a tmpfs at `target`.
    pub fn tmpfs(target: impl Into<String>) -> Self {
        Self {
            kind: MountKind::Tmpfs,
            source: String::new(),
            target: target.into(),
            read_only: false,
            size: None,
        }
    }

    /// Cap this tmpfs at `size` (adapter-native spelling).
    pub fn with_size(mut self, size: impl Into<String>) -> Self {
        self.size = Some(size.into());
        self
    }

    #[must_use]
    pub const fn with_read_only(mut self, read_only: bool) -> Self {
        self.read_only = read_only;
        self
    }

    /// Why this mount cannot be applied, if it cannot.
    ///
    /// Checked by the caller before handing a spec to an adapter, so a
    /// contradiction is a clear error at the seam rather than each adapter
    /// improvising — the failure this exists to prevent is the SILENT one,
    /// so it must not be swapped for a silently ignored field.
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

const DENIED_DEVICES: &[&str] = &["/dev/mem", "/dev/kmem", "/dev/port", "/dev/kmsg"];

#[cfg(target_os = "linux")]
const LINUX_MEMORY_DEVICE_MAJOR: u64 = 1;

fn device_path(source: &str) -> Result<PathBuf, String> {
    if source.split('/').any(|seg| seg == "..") {
        return Err("`..` is not allowed".into());
    }
    if !Path::new(source).is_absolute() {
        return Err("must be an absolute path under /dev".into());
    }
    let path = normalize_absolute(source)?;
    device_location_error(&path).map_or(Ok(path), Err)
}

fn device_location_error(path: &Path) -> Option<String> {
    let segs = lowered(path);
    if segs.len() < 2 || segs.first().is_none_or(|root| root != "dev") {
        return Some("is not a node under /dev".into());
    }
    DENIED_DEVICES
        .iter()
        .any(|denied| starts_with_ci(path, Path::new(denied)))
        .then(|| "exposes host memory or the kernel log".into())
}

fn container_path_error(target: &str) -> Option<String> {
    if !Path::new(target).is_absolute() {
        return Some("must be an absolute path".into());
    }
    target
        .split('/')
        .any(|seg| seg == "..")
        .then(|| "`..` is not allowed".into())
}

fn device_on_host_check(source: &str) -> Result<(), String> {
    let resolved = device_path(source)?
        .canonicalize()
        .map_err(|e| format!("cannot resolve on this host: {e}"))?;
    if let Some(why) = device_location_error(&resolved) {
        return Err(format!("resolves to {}, which {why}", resolved.display()));
    }
    let meta = resolved
        .metadata()
        .map_err(|e| format!("cannot inspect: {e}"))?;
    device_node_error(&meta).map_or(Ok(()), Err)
}

#[cfg(unix)]
fn device_node_error(meta: &std::fs::Metadata) -> Option<String> {
    use std::os::unix::fs::FileTypeExt;
    let file_type = meta.file_type();
    if file_type.is_block_device() {
        return Some("is a block device; only character devices may be passed through".into());
    }
    if !file_type.is_char_device() {
        return Some("is not a character device".into());
    }
    #[cfg(target_os = "linux")]
    if linux_device_major(std::os::unix::fs::MetadataExt::rdev(meta)) == LINUX_MEMORY_DEVICE_MAJOR {
        return Some("is a memory-class device".into());
    }
    None
}

#[cfg(not(unix))]
fn device_node_error(_meta: &std::fs::Metadata) -> Option<String> {
    Some("device passthrough needs a unix host".into())
}

#[cfg(target_os = "linux")]
const fn linux_device_major(rdev: u64) -> u64 {
    ((rdev >> 8) & 0xfff) | ((rdev >> 32) & !0xfff)
}

fn stop_signal_error(signal: &str) -> Option<String> {
    let well_formed = !signal.is_empty()
        && signal.len() <= 32
        && signal
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-'));
    (!well_formed).then(|| format!("stop_signal `{signal}` is not a signal name or number"))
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
    p.len() >= q.len() && p[..q.len()] == q[..]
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
    (!host.is_empty() && !host.contains('/')).then_some((host, &rest[1..]))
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
        .find(|pat| segs.windows(pat.len()).any(|w| w == &pat[..]))
    {
        return Some(format!("contains protected segment {}", pat.join("/")));
    }
    if ancestors && segs.len() == 2 && HOME_PARENTS.contains(&segs[0].as_str()) {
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
                if segs.len() == 2
                    && (HOME_PARENTS.contains(&segs[0].as_str()) || segs == ["var", "lib"])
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
    pub const fn with_loopback_publish(mut self, loopback_publish: bool) -> Self {
        self.loopback_publish = loopback_publish;
        self
    }

    #[must_use]
    pub fn with_devices(mut self, devices: Vec<Device>) -> Self {
        self.devices = devices;
        self
    }

    #[must_use]
    pub const fn with_user(mut self, user: RunAs) -> Self {
        self.user = Some(user);
        self
    }

    #[must_use]
    pub const fn with_memory_limit(mut self, bytes: std::num::NonZeroU64) -> Self {
        self.memory_limit = Some(bytes);
        self
    }

    #[must_use]
    pub fn with_healthcheck(mut self, healthcheck: Healthcheck) -> Self {
        self.healthcheck = Some(healthcheck);
        self
    }

    #[must_use]
    pub fn with_stop_signal(mut self, signal: impl Into<String>) -> Self {
        self.stop_signal = Some(signal.into());
        self
    }

    pub fn validate(&self) -> Result<(), DeployError> {
        let mut errs = self.mount_errors();
        errs.extend(self.publish_errors());
        errs.extend(self.container_option_errors());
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

    pub fn validate_for_runtime(&self, runtime: Runtime) -> Result<(), DeployError> {
        let errs = self.fields_unsupported_on(runtime);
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

    #[must_use]
    fn fields_unsupported_on(&self, runtime: Runtime) -> Vec<String> {
        if matches!(runtime, Runtime::Docker | Runtime::Podman) {
            return Vec::new();
        }
        [
            ("devices", !self.devices.is_empty()),
            ("user", self.user.is_some()),
            ("memory_limit", self.memory_limit.is_some()),
            ("healthcheck", self.healthcheck.is_some()),
            ("stop_signal", self.stop_signal.is_some()),
        ]
        .into_iter()
        .filter(|(_, set)| *set)
        .map(|(field, _)| {
            format!(
                "`{field}` applies only to container runtimes; a {} target cannot honour it",
                runtime.as_str()
            )
        })
        .collect()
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
        for m in canonical
            .mounts
            .iter_mut()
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
        if on_host {
            errs.extend(canonical.devices.iter().filter_map(|d| {
                device_on_host_check(&d.source)
                    .err()
                    .map(|why| format!("device {}: {why}", d.source))
            }));
        }
        if errs.is_empty() {
            Ok(canonical)
        } else {
            Err(refuse(errs.join("; ")))
        }
    }

    /// Every port must name a safe bind address; a bare `host:container`
    /// would publish on every host interface.
    #[must_use]
    pub fn publish_errors(&self) -> Vec<String> {
        self.ports
            .iter()
            .filter_map(|p| utils::publish::check_publish(p).err())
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

    #[must_use]
    pub fn container_option_errors(&self) -> Vec<String> {
        self.devices
            .iter()
            .filter_map(Device::validation_error)
            .chain(
                self.healthcheck
                    .as_ref()
                    .and_then(Healthcheck::validation_error),
            )
            .chain(self.stop_signal.as_deref().and_then(stop_signal_error))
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
}

// ── Target trait ──────────────────────────────────────────────────────────

/// A deploy-target adapter. proxmox implements Lxc/Vm targets; docker/dockge
/// implement container targets. A single adapter is one concrete `(host,
/// runtime, kind)` target. Default trait methods return
/// [`DeployError::Unsupported`] so a target only overrides the operations its
/// [`DeployTarget::capabilities`] advertise.
#[async_trait]
pub trait DeployTarget: Send + Sync {
    /// The machine this target runs workloads on.
    fn host(&self) -> &str;
    /// What executes the workload (Docker/Podman/Lxc/Vm).
    fn runtime(&self) -> Runtime;
    /// How orca provisions/manages it on that runtime (Dockge/Compose/…).
    fn kind(&self) -> TargetKind;
    fn capabilities(&self) -> Vec<DeployCapability>;

    /// Composite identity — the `(host, runtime, kind)` triple. This is the
    /// registry key; it is compared field-by-field, never flattened to a string.
    fn id(&self) -> TargetId {
        TargetId {
            host: self.host().to_owned(),
            runtime: self.runtime(),
            kind: self.kind(),
        }
    }

    /// Target descriptor for `deploy.list` / topology.
    fn target(&self) -> Target {
        Target {
            uuid: self.id().uuid(),
            id: self.id(),
            endpoint: self.endpoint(),
            capabilities: self.capabilities(),
            provisioning: self.provisioning(),
            data_roots: self.data_roots(),
        }
    }

    /// Non-secret endpoint string for display.
    fn endpoint(&self) -> String;

    /// The typed placement + sizing profile this target provisions against, if
    /// any. The impl *is* the target, so it holds (and returns) its own config;
    /// [`launch`](DeployTarget::launch) reads it alongside the [`WorkloadSpec`].
    /// A container target that needs no sizing leaves this `None` (the default).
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

    /// Materialize a new instance from `spec` + this target's
    /// [`provisioning`](DeployTarget::provisioning) profile. The create-half of a
    /// cross-target transfer.
    async fn provision(&self, _spec: &WorkloadSpec) -> Result<DeployOutcome, DeployError> {
        Err(DeployError::Unsupported(
            self.id().describe(),
            DeployCapability::Provision,
        ))
    }

    /// Tear the named workload's instance down. The retire-half of a transfer,
    /// run against the source once the destination verifies healthy.
    async fn destroy(&self, _workload: &str) -> Result<DeployOutcome, DeployError> {
        Err(DeployError::Unsupported(
            self.id().describe(),
            DeployCapability::Destroy,
        ))
    }

    /// Bring an existing, unmanaged instance under management per `req`, without
    /// recreating it. Idempotent for an already-managed instance.
    async fn adopt(&self, _req: &AdoptRequest) -> Result<DeployOutcome, DeployError> {
        Err(DeployError::Unsupported(
            self.id().describe(),
            DeployCapability::Adopt,
        ))
    }

    /// Observe the named workload's lifecycle state without mutating it.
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

const TARGET_NAMESPACE: Uuid = Uuid::from_u128(0x5d1c_7a3e_4b2f_4e8a_9c61_0f3d_8e2a_b7c4);

impl TargetId {
    #[must_use]
    pub fn canonical_key(&self) -> String {
        let host = normalize_host(&self.host);
        format!("{host}/{}/{}", self.runtime.as_str(), self.kind.as_str())
    }

    #[must_use]
    pub fn uuid(&self) -> Uuid {
        Uuid::new_v5(&TARGET_NAMESPACE, self.canonical_key().as_bytes())
    }

    /// A human-readable rendering of the triple for logs/errors ONLY. This is a
    /// display string, never an identifier — code matches on the discrete
    /// `host`/`runtime`/`kind` fields, never by parsing this back.
    #[must_use]
    pub fn describe(&self) -> String {
        format!(
            "host={} runtime={:?} kind={:?}",
            self.host, self.runtime, self.kind
        )
    }
}

// ── Process-global registry ─────────────────────────────────────────────────

type Entry = (Uuid, Arc<dyn DeployTarget>);

static GLOBAL: LazyLock<RwLock<Vec<Entry>>> = LazyLock::new(|| RwLock::new(Vec::new()));

/// Register a deploy target with the process-global registry. Each adapter
/// (proxmox, docker, dockge, …) calls this from its bootstrap once per
/// configured target. Re-registering the same `(host, runtime, kind)` triple
/// replaces the existing entry so a dev rebuild / reconnect doesn't duplicate
/// targets.
pub fn register_target(target: Arc<dyn DeployTarget>) {
    let mut g = GLOBAL.write().expect("deploy-target registry poisoned");
    let uuid = target.id().uuid();
    if let Some(slot) = g.iter_mut().find(|(u, _)| *u == uuid) {
        slot.1 = target;
    } else {
        g.push((uuid, target));
    }
}

/// Snapshot of every registered target. Consumers iterate this rather than
/// naming specific runtime kinds.
pub fn targets() -> Vec<Arc<dyn DeployTarget>> {
    GLOBAL
        .read()
        .expect("deploy-target registry poisoned")
        .iter()
        .map(|(_, t)| Arc::clone(t))
        .collect()
}

pub fn entries() -> Vec<(Uuid, Arc<dyn DeployTarget>)> {
    GLOBAL
        .read()
        .expect("deploy-target registry poisoned")
        .clone()
}

pub fn target(uuid: &Uuid) -> Option<Arc<dyn DeployTarget>> {
    GLOBAL
        .read()
        .expect("deploy-target registry poisoned")
        .iter()
        .find(|(u, _)| u == uuid)
        .map(|(_, t)| Arc::clone(t))
}

/// Look up a single target by its composite identity.
pub fn target_by_triple(id: &TargetId) -> Option<Arc<dyn DeployTarget>> {
    GLOBAL
        .read()
        .expect("deploy-target registry poisoned")
        .iter()
        .find(|(u, _)| *u == id.uuid())
        .map(|(_, t)| Arc::clone(t))
}

#[must_use]
pub fn target_key(id: &TargetId) -> String {
    format!("{}/{:?}/{:?}", id.host, id.runtime, id.kind)
}

/// Descriptor rows for every registered target — the `deploy.list` view.
#[must_use]
pub fn descriptors() -> Vec<Target> {
    entries()
        .into_iter()
        .map(|(uuid, t)| Target { uuid, ..t.target() })
        .collect()
}

/// Deregister the target identified by `id`, if present. The removal path the
/// reload/unload flow needs: a plugin's domain-registration must be reversible
/// so unloading a plugin drops its targets from the registry rather than
/// leaving stale rows pointing at an invoke thunk whose plugin is gone.
/// Returns `true` if a target was removed.
pub fn deregister_target(id: &TargetId) -> bool {
    let mut g = GLOBAL.write().expect("deploy-target registry poisoned");
    let before = g.len();
    let uuid = id.uuid();
    g.retain(|(u, _)| *u != uuid);
    before != g.len()
}

/// Deregister *every* target on `host`, returning how many were removed. The
/// loader's plugin-unload path is keyed by the backend `name` it recorded at
/// load, which for this domain is the host axis; a single plugin may have
/// registered several `(runtime, kind)` targets under that host, so unloading
/// it must drop all of them. Used by the loader; the precise
/// [`deregister_target`] is for targeted removal (e.g. after a migration
/// retires a source).
pub fn deregister_host(host: &str) -> usize {
    let mut g = GLOBAL.write().expect("deploy-target registry poisoned");
    let before = g.len();
    let host = normalize_host(host);
    g.retain(|(_, t)| normalize_host(t.host()) != host);
    before - g.len()
}

/// The synchronous invoke thunk a loaded plugin's domain target is driven
/// through: `(op, args_json) -> Result<result_json, error_string>`. The loader
/// supplies a closure that marshals `op` into a `"{invoke_prefix}.{op}"` tool
/// call over the subprocess wire. Kept as a plain `Fn` of strings so
/// this crate stays free of any dependency on the loader crates (no cycle):
/// the loader owns the transport, deploy-target owns the domain shape.
///
/// Host-side (in-process) only: the thunk drives a *loaded plugin* over the
/// subprocess wire — a daemon/host concern. A thin subprocess plugin links no loader
/// path and no tokio, so the whole proxy surface is gated out on thin,
/// consistent with `http`/`db` being capabilities rather than always-linked.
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

/// Build and register a [`DeployTarget`] from a plugin's backend descriptor plus
/// an [`InvokeThunk`]. The loader calls this from its domain dispatch table; it
/// parses the discrete `host` / `runtime` / `kind` / `capabilities` strings into
/// the domain enums and wires every advertised operation back through `invoke`.
///
/// The three identity axes arrive as separate strings — never one composite
/// token — so the registry keys on the discrete triple. Unknown enum values are
/// rejected so a typo surfaces at load, not at first use. Registration replaces
/// any existing target with the same triple (idempotent reload), matching
/// [`register_target`]'s semantics.
#[cfg(feature = "in-process")]
#[allow(clippy::too_many_arguments)]
pub fn register_from_def(
    host: String,
    runtime: &str,
    kind: &str,
    endpoint: String,
    capabilities: &[String],
    provisioning: Option<ProvisioningConfig>,
    data_roots: Vec<String>,
    invoke: InvokeThunk,
) -> Result<(), DeployError> {
    let runtime = parse_runtime(runtime)?;
    let kind = parse_kind(kind)?;
    let capabilities = capabilities
        .iter()
        .map(|c| parse_capability(c))
        .collect::<Result<Vec<_>, _>>()?;
    register_target(Arc::new(DeployProxy {
        host,
        runtime,
        kind,
        endpoint,
        capabilities,
        provisioning,
        data_roots,
        invoke,
    }));
    Ok(())
}

// Parse helpers exist only to validate a loaded plugin's `BackendDef` strings in
// `register_from_def`, so they gate with the proxy. Thin plugins declare their
// axes in Rust, not as loader strings.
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

/// A [`DeployTarget`] backed by a subprocess plugin reached over the JSON-proxy
/// wire. Each async trait method serializes its args to JSON, offloads the
/// synchronous [`InvokeThunk`] onto `spawn_blocking` (so a slow/wedged plugin
/// never blocks the async runtime), and deserializes the JSON result.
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
impl DeployProxy {
    fn target_key(&self) -> String {
        target_key(&DeployTarget::id(self))
    }

    /// Run one proxied op on the blocking pool and deserialize its JSON result.
    /// `op` is the bare operation name (the loader's thunk prepends the plugin's
    /// invoke prefix); `args` is the op's typed args object.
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
        spec.validate_for_target(&self.data_roots)?;
        spec.validate_for_runtime(self.runtime)?;
        self.call(OP_LAUNCH, LaunchArgs { spec: spec.clone() })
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
        spec.validate_for_target(&self.data_roots)?;
        spec.validate_for_runtime(self.runtime)?;
        self.call(OP_PROVISION, ProvisionArgs { spec: spec.clone() })
            .await
    }

    async fn destroy(&self, workload: &str) -> Result<DeployOutcome, DeployError> {
        self.call(
            OP_DESTROY,
            WorkloadArg {
                workload: workload.to_owned(),
            },
        )
        .await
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

// ── Proxy wire-args ───────────────────────────────────────────────────────
// Typed args objects each proxied op serializes across the FFI invoke boundary.
// Defined (not `json!`'d) so the wire contract is explicit and both halves —
// the host `DeployProxy` (encode) and the plugin-side `dispatch_op` (decode) —
// share one shape, no opaque `Value`. Un-gated: `dispatch_op` compiles on thin.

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

/// Plugin-side inverse of [`DeployProxy`]: decode a proxied op's JSON args and
/// route it to an in-process [`DeployTarget`], returning the op's JSON-encoded
/// [`DeployOutcome`] (or an error string). `op` is the bare op name (the loader
/// thunk strips the invoke prefix first).
///
/// Both halves of the deploy-target FFI boundary live in this crate so the wire
/// contract has one source of truth: `DeployProxy` (host side) encodes `op` +
/// args into `"{invoke_prefix}.{op}"` calls; this (plugin side) decodes them
/// against the *same* [`LaunchArgs`]/[`WorkloadArg`] structs and dispatches to
/// the target. A subprocess plugin's `backend_dispatch` is therefore one call to
/// this fn — never a hand-copied per-op `match` that drifts from the proxy. It is
/// tokio-free (a thin plugin drives it through the reactor's `block_on`), so it
/// gates with neither the proxy nor tokio.
#[allow(clippy::disallowed_types)] // erased-invoke dispatch seam — Value in/out.
pub async fn dispatch_op(
    target: &dyn DeployTarget,
    op: &str,
    args: serde_json::Value,
) -> Result<serde_json::Value, serde_json::Value> {
    fn enc<T: Serialize>(value: &T) -> Result<serde_json::Value, serde_json::Value> {
        serde_json::to_value(value)
            .map_err(|e| serde_json::Value::String(format!("failed to encode result: {e}")))
    }
    fn dec<T: serde::de::DeserializeOwned>(
        op: &str,
        args: serde_json::Value,
    ) -> Result<T, serde_json::Value> {
        serde_json::from_value(args)
            .map_err(|e| serde_json::Value::String(format!("invalid `{op}` args: {e}")))
    }
    fn err<E: std::fmt::Display>(e: E) -> serde_json::Value {
        serde_json::Value::String(e.to_string())
    }

    match op {
        OP_LAUNCH => {
            let a: LaunchArgs = dec(op, args)?;
            let spec = a
                .spec
                .validate_on_host(&target.data_roots(), utils::home::orca_home().as_deref())
                .map_err(err)?;
            enc(&target.launch(&spec).await.map_err(err)?)
        }
        OP_STOP => {
            let a: WorkloadArg = dec(op, args)?;
            enc(&target.stop(&a.workload).await.map_err(err)?)
        }
        OP_RESTART => {
            let a: WorkloadArg = dec(op, args)?;
            enc(&target.restart(&a.workload).await.map_err(err)?)
        }
        OP_PROVISION => {
            let a: ProvisionArgs = dec(op, args)?;
            let spec = a
                .spec
                .validate_on_host(&target.data_roots(), utils::home::orca_home().as_deref())
                .map_err(err)?;
            enc(&target.provision(&spec).await.map_err(err)?)
        }
        OP_DESTROY => {
            let a: WorkloadArg = dec(op, args)?;
            enc(&target.destroy(&a.workload).await.map_err(err)?)
        }
        OP_ADOPT => {
            let a: AdoptArgs = dec(op, args)?;
            enc(&target.adopt(&a.req).await.map_err(err)?)
        }
        OP_STATUS => {
            let a: WorkloadArg = dec(op, args)?;
            enc(&target.status(&a.workload).await.map_err(err)?)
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
            Ok(DeployOutcome {
                workload: spec.name.clone(),
                id: Some("101".into()),
                state: Some("running".into()),
                detail: None,
            })
        }
    }

    #[test]
    fn register_and_snapshot_round_trip() {
        let id = pve_lxc_id();
        deregister_target(&id);
        register_target(Arc::new(FakeProxmox {
            host: "host-b".into(),
        }));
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

        // Re-register same triple replaces rather than duplicates.
        register_target(Arc::new(FakeProxmox {
            host: "host-b".into(),
        }));
        assert_eq!(descriptors().iter().filter(|t| t.id == id).count(), 1);

        assert!(deregister_target(&id));
        assert!(target_by_triple(&id).is_none());
    }

    #[test]
    fn uuid_is_stable_and_resolves_the_target() {
        let id = TargetId {
            host: "host-uuid".into(),
            ..pve_lxc_id()
        };
        assert_eq!(
            id.uuid(),
            Uuid::parse_str("fa3fdf1c-fcf8-5d02-ad1b-b020e71620ac").unwrap()
        );
        let shouty = TargetId {
            host: "HOST-UUID.".into(),
            ..pve_lxc_id()
        };
        assert_eq!(shouty.uuid(), id.uuid());
        assert_eq!(id.canonical_key(), "host-uuid/lxc/proxmox");
        assert_eq!(id.uuid().get_version_num(), 5);
        let other = TargetId {
            host: "host-c".into(),
            ..pve_lxc_id()
        };
        assert_ne!(id.uuid(), other.uuid());

        deregister_target(&id);
        register_target(Arc::new(FakeProxmox {
            host: "host-uuid".into(),
        }));
        let found = target(&id.uuid()).expect("lookup by uuid");
        assert_eq!(found.id(), id);
        let row = descriptors().into_iter().find(|t| t.id == id).unwrap();
        assert_eq!(row.uuid, id.uuid());
        deregister_target(&id);
        assert!(target(&id.uuid()).is_none());
    }

    #[test]
    fn host_spelling_variants_resolve_and_deregister_one_target() {
        let id = TargetId {
            host: "spell-host".into(),
            ..pve_lxc_id()
        };
        register_target(Arc::new(FakeProxmox {
            host: "spell-host".into(),
        }));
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
        register_target(Arc::new(FakeProxmox {
            host: "spell-host".into(),
        }));
        assert_eq!(deregister_host("SPELL-HOST."), 1);
        assert!(target(&id.uuid()).is_none());
    }

    #[test]
    fn same_host_runtime_different_kind_are_distinct() {
        // host-a + docker + dockge  vs  host-a + docker + cli: same host and
        // runtime, different management kind → two separate targets. This is
        // exactly why identity can't be a single flattened name.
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
        // restart not in capabilities → default trait impl refuses.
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
            Ok(DeployOutcome {
                workload: spec.name.clone(),
                id: Some("cid".into()),
                state: Some("running".into()),
                detail: None,
            })
        }
        async fn stop(&self, workload: &str) -> Result<DeployOutcome, DeployError> {
            Ok(DeployOutcome {
                workload: workload.to_owned(),
                id: None,
                state: Some("stopped".into()),
                detail: None,
            })
        }
        async fn restart(&self, workload: &str) -> Result<DeployOutcome, DeployError> {
            Ok(DeployOutcome {
                workload: workload.to_owned(),
                id: None,
                state: Some("running".into()),
                detail: None,
            })
        }
    }

    #[test]
    fn dispatch_op_routes_launch_stop_restart_and_rejects_unknown() {
        let t = FakeLifecycle;
        // launch decodes LaunchArgs { spec } and re-encodes the DeployOutcome.
        let out = futures_block(dispatch_op(
            &t,
            OP_LAUNCH,
            serde_json::json!({"spec":{"name":"web","env":[],"mounts":[],"ports":[]}}),
        ))
        .expect("launch dispatches");
        assert_eq!(out["workload"], serde_json::json!("web"));
        assert_eq!(out["state"], serde_json::json!("running"));

        // stop / restart decode WorkloadArg { workload }.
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

        // Unknown op is a clean error, never a panic.
        assert!(futures_block(dispatch_op(&t, "teleport", serde_json::json!({}))).is_err());
    }

    // A target that advertises the lifecycle primitives — the shape a Proxmox
    // Vm/Lxc adapter will take (provision/destroy/adopt/status).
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
            Ok(DeployOutcome {
                workload: spec.name.clone(),
                id: Some("201".into()),
                state: Some("stopped".into()),
                detail: Some("created".into()),
            })
        }
        async fn destroy(&self, workload: &str) -> Result<DeployOutcome, DeployError> {
            Ok(DeployOutcome {
                workload: workload.to_owned(),
                id: None,
                state: Some("destroyed".into()),
                detail: None,
            })
        }
        async fn adopt(&self, req: &AdoptRequest) -> Result<DeployOutcome, DeployError> {
            Ok(DeployOutcome {
                workload: req.name.clone().unwrap_or_else(|| "adopted".into()),
                id: Some(req.native_id.clone()),
                state: Some("running".into()),
                detail: Some("adopted".into()),
            })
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

        // provision decodes ProvisionArgs { spec } and re-encodes the outcome.
        let out = futures_block(dispatch_op(
            &t,
            OP_PROVISION,
            serde_json::json!({"spec":{"name":"runner","env":[],"mounts":[],"ports":[]}}),
        ))
        .expect("provision dispatches");
        assert_eq!(out["workload"], serde_json::json!("runner"));
        assert_eq!(out["id"], serde_json::json!("201"));

        // adopt decodes AdoptArgs { req }.
        let adopted = futures_block(dispatch_op(
            &t,
            OP_ADOPT,
            serde_json::json!({"req":{"native_id":"105","name":"node-12"}}),
        ))
        .expect("adopt dispatches");
        assert_eq!(adopted["workload"], serde_json::json!("node-12"));
        assert_eq!(adopted["id"], serde_json::json!("105"));

        // status decodes WorkloadArg { workload } and returns a TargetStatus.
        let st = futures_block(dispatch_op(
            &t,
            OP_STATUS,
            serde_json::json!({"workload":"node-12"}),
        ))
        .expect("status dispatches");
        assert_eq!(st["exists"], serde_json::json!(true));
        assert_eq!(st["state"], serde_json::json!("running"));

        // destroy decodes WorkloadArg { workload }.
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
        // FakeProxmox advertises only Launch/Stop, so every lifecycle primitive
        // falls through to the default trait impl and refuses by capability.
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
        // Lifecycle primitives round-trip on the same wire seam.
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
        // New lifecycle capabilities parse back from their wire strings.
        assert!(parse_capability("provision").is_ok());
        assert!(parse_capability("destroy").is_ok());
        assert!(parse_capability("adopt").is_ok());
        assert!(parse_capability("status").is_ok());
    }

    // Minimal blocking executor for the trait's async default-method test
    // without pulling a runtime into a unit test.
    fn futures_block<F: Future>(fut: F) -> F::Output {
        use std::task::{Context, Poll, RawWaker, RawWakerVTable, Waker};
        fn noop(_: *const ()) {}
        fn clone(_: *const ()) -> RawWaker {
            RawWaker::new(std::ptr::null(), &VT)
        }
        static VT: RawWakerVTable = RawWakerVTable::new(clone, noop, noop, noop);
        let waker = unsafe { Waker::from_raw(RawWaker::new(std::ptr::null(), &VT)) };
        let mut cx = Context::from_waker(&waker);
        let mut fut = Box::pin(fut);
        loop {
            if let Poll::Ready(v) = fut.as_mut().poll(&mut cx) {
                return v;
            }
        }
    }

    // ── tmpfs mounts (#603) ────────────────────────────────────────────────

    #[test]
    fn a_spec_written_before_tmpfs_existed_still_deserializes() {
        // The whole point of defaulting `kind`: every WorkloadSpec already in a
        // plugin repo predates this field and must keep working untouched.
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
        // Adapters key off this string; `"tmpfs"` is the wire contract.
        let json = serde_json::to_string(&Mount::tmpfs("/run")).unwrap();
        assert!(json.contains(r#""kind":"tmpfs""#), "{json}");
        // An unsized tmpfs must not emit a null the adapter has to special-case.
        assert!(!json.contains("size"), "{json}");
    }

    #[test]
    fn a_contradictory_mount_is_rejected_rather_than_half_applied() {
        // Each of these would otherwise be silently ignored by some adapter and
        // honoured by another — the exact silent-degradation class in #603.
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
        for resolve in [&unresolvable as &Resolver, &fixed(&[])] {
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

    fn with_devices(sources: &[&str]) -> WorkloadSpec {
        WorkloadSpec::new("radio").with_devices(
            sources
                .iter()
                .map(|s| Device::new(*s, "/dev/ttyUSB0"))
                .collect(),
        )
    }

    #[test]
    fn runtime_options_default_to_absent_and_stay_off_the_wire() {
        let spec = WorkloadSpec::new("x");
        assert!(spec.devices.is_empty());
        assert!(spec.user.is_none());
        assert!(spec.memory_limit.is_none());
        assert!(spec.healthcheck.is_none());
        assert!(spec.stop_signal.is_none());
        assert_eq!(
            serde_json::to_string(&spec).unwrap(),
            r#"{"name":"x","image":null,"env":[],"mounts":[],"ports":[]}"#
        );
        let wire: WorkloadSpec = serde_json::from_str(r#"{"name":"x"}"#).unwrap();
        assert!(wire.devices.is_empty() && wire.user.is_none() && wire.healthcheck.is_none());
    }

    #[test]
    fn runtime_options_round_trip() {
        let spec = WorkloadSpec::new("broker")
            .with_devices(vec![Device::new(
                "/dev/serial/by-id/usb-zigbee",
                "/dev/ttyUSB0",
            )])
            .with_user(RunAs {
                uid: 1883,
                gid: 1883,
            })
            .with_memory_limit(std::num::NonZeroU64::new(256 * 1024 * 1024).unwrap())
            .with_healthcheck(Healthcheck {
                command: vec!["/bin/probe".into(), "--ready".into()],
                interval_secs: std::num::NonZeroU32::new(30),
                timeout_secs: std::num::NonZeroU32::new(5),
                retries: std::num::NonZeroU32::new(3),
                start_period_secs: std::num::NonZeroU32::new(10),
            })
            .with_stop_signal("SIGINT");
        let json = serde_json::to_string(&spec).unwrap();
        let back: WorkloadSpec = serde_json::from_str(&json).unwrap();
        assert_eq!(serde_json::to_string(&back).unwrap(), json);
        assert_eq!(back.devices, spec.devices);
        assert_eq!(
            back.user,
            Some(RunAs {
                uid: 1883,
                gid: 1883
            })
        );
        assert_eq!(back.memory_limit, spec.memory_limit);
        assert_eq!(back.healthcheck, spec.healthcheck);
        assert_eq!(back.stop_signal.as_deref(), Some("SIGINT"));
        assert_eq!(
            RunAs {
                uid: 1883,
                gid: 1883
            }
            .to_string(),
            "1883:1883"
        );
        assert!(spec.validate().is_ok());
    }

    #[test]
    fn character_devices_under_dev_are_accepted() {
        for source in [
            "/dev/ttyUSB0",
            "/dev/ttyACM0",
            "/dev/serial/by-id/usb-Silicon_Labs_CP2102N-if00-port0",
        ] {
            assert!(with_devices(&[source]).validate().is_ok(), "{source}");
        }
    }

    #[test]
    fn devices_outside_dev_or_exposing_memory_are_refused() {
        for source in [
            "ttyUSB0",
            "/dev",
            "/dev/",
            "/dev/../etc/shadow",
            "/dev/serial/../mem",
            "/etc/shadow",
            "/tmp/ttyUSB0",
            "/dev/mem",
            "/dev/kmem",
            "/dev/port",
            "/dev/kmsg",
            "/DEV/MEM",
        ] {
            let err = with_devices(&[source]).validate().unwrap_err().to_string();
            assert!(err.contains(&format!("device {source}")), "{source}: {err}");
        }
        let bad_target =
            WorkloadSpec::new("radio").with_devices(vec![Device::new("/dev/ttyUSB0", "ttyUSB0")]);
        assert!(bad_target.validate().is_err());
    }

    #[test]
    fn devices_on_host_must_exist_as_character_devices() {
        let err = host_err(&with_devices(&["/dev/orca-no-such-radio"]), &[], None);
        assert!(err.contains("cannot resolve"), "{err}");
        let file = tempfile::NamedTempFile::new().unwrap();
        let meta = file.path().metadata().unwrap();
        assert_eq!(
            device_node_error(&meta).as_deref(),
            Some("is not a character device")
        );
    }

    #[test]
    fn malformed_healthcheck_and_stop_signal_are_refused() {
        let empty = WorkloadSpec::new("x").with_healthcheck(Healthcheck::default());
        assert!(
            empty
                .validate()
                .unwrap_err()
                .to_string()
                .contains("healthcheck")
        );
        for good in ["SIGTERM", "INT", "15", "SIGRTMIN+3"] {
            assert!(
                WorkloadSpec::new("x")
                    .with_stop_signal(good)
                    .validate()
                    .is_ok(),
                "{good}"
            );
        }
        for bad in ["", "SIG TERM", "TERM;reboot", "$(x)"] {
            assert!(
                WorkloadSpec::new("x")
                    .with_stop_signal(bad)
                    .validate()
                    .is_err(),
                "{bad}"
            );
        }
    }

    #[test]
    fn non_container_runtimes_refuse_container_only_fields() {
        let spec = with_devices(&["/dev/ttyACM0"]).with_user(RunAs { uid: 1, gid: 1 });
        assert!(spec.validate_for_runtime(Runtime::Docker).is_ok());
        assert!(spec.validate_for_runtime(Runtime::Podman).is_ok());
        for runtime in [Runtime::Lxc, Runtime::Vm] {
            let err = spec.validate_for_runtime(runtime).unwrap_err().to_string();
            assert!(err.contains("`devices`") && err.contains("`user`"), "{err}");
        }
        assert!(
            WorkloadSpec::new("ct")
                .validate_for_runtime(Runtime::Lxc)
                .is_ok()
        );
    }
}
