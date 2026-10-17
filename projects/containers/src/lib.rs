//! Unified container runtime aggregator.
//!
//! C2 lands the first two real adapters on top of the C1 scaffolding:
//! `adapters::docker::DockerAdapter` (bollard against the local Docker
//! Engine API) and `adapters::lxc_proxmox::LxcProxmoxAdapter` (which shells
//! `pct list` then parses `/etc/pve/lxc/<vmid>.conf`). The reconciliation
//! loop itself still lands in C3.
//!
//! ## Architecture
//!
//! Containers, VMs, and inventory are split across three crates by deliberate
//! design (memory: project-containers-vms-split-inventory-aggregator):
//!
//! - **this crate** (`containers`) — runtime-agnostic container model and the
//!   adapter trait shared by docker + lxc + podman + nspawn.
//! - `vms` (separate crate) — virtual-machine lifecycle. Different state
//!   machine, different remediation primitives.
//! - `inventory` (separate crate) — server-side aggregator that fans out to
//!   colocated `containers` / `vms` collectors per host
//!   ([[project-colocated-api-collectors]]).
//!
//! ## Plugin namespace
//!
//! All tools registered by this crate live under the `containers` namespace.
//! `containers.list` returns the unified view across every detected runtime
//! on the local host. Cross-host queries route via mesh dispatch
//! ([[project-universal-peer-dispatch]]).
//!
//! ## Adapter registry
//!
//! The runtime adapters follow the same plug-in shape as
//! `projects/notifications/`: every adapter implements [`RuntimeAdapter`] and
//! is registered against a process-global registry by the host bootstrap.
//! `containers.list` iterates the registered set rather than reaching for
//! specific runtimes by name. The default builder
//! [`adapters::builtin_adapters`] consults [`detect_available_runtimes`] and
//! returns one trait object per runtime found on PATH/socket, so single-host
//! installs work without any wiring code. Hosts that need a non-default mix
//! (mocked adapter in tests, future Podman/nspawn) call
//! [`register_adapter`] directly.

use derive::orca_async;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::{Arc, LazyLock, RwLock};
use thiserror::Error;

use crate::breaker::HostObservation;

pub mod ffi;
pub use ffi::{CAP_WEDGE_RECOVER, InvokeThunk, dispatch_op, register_from_def};
pub mod breaker;
pub mod owner;
pub mod reconciler;
pub mod wedge;

// ── Runtime kinds ──────────────────────────────────────────────────────────

/// Which container runtime backs an adapter / container row.
///
/// `RuntimeKind` is the single discriminator the reconciler keys on when it
/// picks a remediation primitive (e.g. `docker start` vs `pct start` vs
/// `machinectl start`). Adding a new runtime in the future means adding a
/// variant here, implementing [`RuntimeAdapter`] for it, and teaching
/// [`detect_available_runtimes`] to probe for it.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, JsonSchema, PartialEq, Eq, Hash)]
#[serde(rename_all = "lowercase")]
pub enum RuntimeKind {
    /// Docker Engine / Moby (CLI today, Engine API later).
    Docker,
    /// Proxmox / mainline LXC (`pct` / `lxc-ls`).
    Lxc,
    /// Podman (rootless or rootful).
    Podman,
    /// systemd-nspawn (`machinectl`).
    Nspawn,
}

impl RuntimeKind {
    /// Stable short string used in tool output, log lines, and route matchers.
    pub fn as_str(self) -> &'static str {
        match self {
            RuntimeKind::Docker => "docker",
            RuntimeKind::Lxc => "lxc",
            RuntimeKind::Podman => "podman",
            RuntimeKind::Nspawn => "nspawn",
        }
    }

    /// Parse the stable short string back into a [`RuntimeKind`]. Inverse of
    /// [`RuntimeKind::as_str`]; used by the FFI seam to reconstruct a plugin
    /// backend's runtime kind from its `BackendDef::kind`.
    // Inherent constructor mirroring `as_str`; returns `Option` (not `Result`),
    // so the `FromStr` trait is a poor fit — keep the symmetric inherent name.
    #[allow(clippy::should_implement_trait)]
    pub fn from_str(s: &str) -> Option<Self> {
        match s {
            "docker" => Some(RuntimeKind::Docker),
            "lxc" => Some(RuntimeKind::Lxc),
            "podman" => Some(RuntimeKind::Podman),
            "nspawn" => Some(RuntimeKind::Nspawn),
            _ => None,
        }
    }
}

// ── Container model ────────────────────────────────────────────────────────

/// Restart policy as declared by the runtime, normalized across docker / lxc /
/// podman / nspawn.
///
/// The reconciler treats `UnlessStopped` and `Always` as "desired = running"
/// (§2.1 source of truth). `No` and `OnFailure` are read-only signals — the
/// reconciler will not auto-restart these.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum RestartPolicy {
    /// `--restart no` (docker), `lxc.start.auto=0` (lxc), etc.
    No,
    /// `--restart on-failure[:max-retries]`.
    OnFailure,
    /// `--restart unless-stopped`.
    UnlessStopped,
    /// `--restart always`, `lxc.start.auto=1`.
    Always,
}

impl RestartPolicy {
    /// True when the operator has declared "this should be running" via the
    /// runtime's own policy field — the primary source of truth for §2.1.
    pub fn desires_running(self) -> bool {
        matches!(self, RestartPolicy::UnlessStopped | RestartPolicy::Always)
    }
}

/// Observed lifecycle state, normalized across runtimes.
///
/// docker's full set (`created`, `restarting`, `running`, `removing`, `paused`,
/// `exited`, `dead`) maps directly. lxc's `STOPPED`/`RUNNING`/`FROZEN`/`ABORTING`/
/// `STARTING`/`STOPPING` map to the closest equivalents.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum ContainerState {
    /// Created but never started (docker `created`, lxc `STOPPED` for a
    /// freshly-created CT).
    Created,
    /// Mid-start.
    Starting,
    /// Live and (per runtime) considered running.
    Running,
    /// Paused / frozen.
    Paused,
    /// Currently shutting down.
    Stopping,
    /// Stopped after running. Distinguished from `Created` because the
    /// reconciler treats clean exits and crashloops differently (§2.1
    /// auto-start vs circuit breaker).
    Exited,
    /// Runtime reports the container as dead / unrecoverable without
    /// re-creation.
    Dead,
    /// Runtime returned a state string we have no mapping for. Recorded
    /// verbatim so operators can see what the raw value was — the reconciler
    /// treats this as "do not act" rather than guessing.
    Unknown,
}

/// One bind mount or volume on a container. The mount source is the key the
/// mounts reconciler uses to build the (mount → dependents) edge for the
/// dep graph ([[self-healing-reconciler.md]] §2.2).
#[derive::snake_aliases]
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ContainerMount {
    /// Host-side path (docker `Source`, lxc `mp*` host part).
    pub source: PathBuf,
    /// Container-side path.
    pub target: PathBuf,
    /// True when the mount is read-only.
    pub read_only: bool,
}

/// One open published port (host:container, protocol).
#[derive::snake_aliases]
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ContainerPort {
    pub host_port: u16,
    pub container_port: u16,
    /// `"tcp"` / `"udp"`. Free-form to admit runtime-specific values without
    /// constraining the model prematurely.
    pub protocol: String,
}

/// Boot-time ordering declared by the runtime. Proxmox LXC `startup:
/// order=N,up=M,down=K` is the motivating shape (§2.1, §2.2 dep ordering);
/// docker has no equivalent and leaves every field `None`. Modeled as typed
/// fields rather than a raw string so the reconciler can compare across
/// runtimes without re-parsing.
#[derive::snake_aliases]
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct StartupOrdering {
    /// Lower-first start order. Proxmox `startup: order=<N>`.
    pub order: Option<u32>,
    /// Seconds to wait after starting this CT before the host considers it
    /// up enough to start the next ordered peer. Proxmox `up=<seconds>`.
    pub up_delay_secs: Option<u32>,
    /// Seconds to wait after issuing shutdown before the host kills the CT.
    /// Proxmox `down=<seconds>`.
    pub down_delay_secs: Option<u32>,
}

impl StartupOrdering {
    /// True when none of the ordering hints are populated.
    pub fn is_empty(&self) -> bool {
        self.order.is_none() && self.up_delay_secs.is_none() && self.down_delay_secs.is_none()
    }
}

/// Normalized container row — the unit every adapter returns and every
/// reconciler consumes.
///
/// Field selection is the §2.1 minimum needed to decide an action:
///
/// - `id` / `name` / `runtime` / `host` — identity and dispatch.
/// - `state` / `restart_policy` — auto-start decision.
/// - `image` — surfaced for operator context and crashloop classification.
/// - `labels` — `orca.skip`, `orca.heal=manual`, `orca.heal.drain=long`
///   gates live here (§2.1 + §2.2 active-write drain).
/// - `mounts` — dep-graph input for the mounts reconciler.
/// - `ports` — surfaced for inventory aggregation; not used by the §2.1
///   loop directly.
/// - `started_at` / `finished_at` — crashloop window math (§2.1 circuit
///   breaker).
/// - `restart_count` — same.
/// - `exit_code` — distinguishes clean exit from crash for the breaker.
/// - `startup` — boot ordering (LXC), feeds the §2.2 forward/reverse
///   restart sequence.
#[derive::snake_aliases]
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Container {
    pub id: String,
    pub name: String,
    pub runtime: RuntimeKind,
    /// Hostname of the machine running this container. Stamped by the
    /// adapter from the local host's identity at list time; downstream
    /// consumers (sort, inventory aggregator) key on this without an
    /// additional hop. Empty string is reserved for the "unknown host"
    /// case where the adapter couldn't determine its own hostname.
    pub host: String,
    pub state: ContainerState,
    /// Operational health, populated by runtime adapters per the layered
    /// precedence rule in [`contract::health`]. Defaults to
    /// [`contract::health::Health::Unknown`] until an adapter reports.
    #[serde(default)]
    pub health: contract::health::Health,
    pub restart_policy: RestartPolicy,
    pub image: Option<String>,
    pub labels: Vec<(String, String)>,
    pub mounts: Vec<ContainerMount>,
    pub ports: Vec<ContainerPort>,
    /// RFC 3339 timestamp the container last entered `Running`.
    pub started_at: Option<String>,
    /// RFC 3339 timestamp the container last exited.
    pub finished_at: Option<String>,
    pub restart_count: u32,
    pub exit_code: Option<i32>,
    /// Boot-time ordering hints (LXC only today). `None` when the runtime
    /// has no ordering primitive (docker).
    pub startup: Option<StartupOrdering>,
}

impl Container {
    /// The §2.1 question: would the reconciler auto-start this container if
    /// it found it in a non-running state right now?
    ///
    /// - `RestartPolicy::UnlessStopped` / `Always` → yes.
    /// - `orca.skip=true` label → no (operator escape hatch).
    ///
    /// `orca.heal=manual` is intentionally **not** checked here: that label
    /// gates the action, not the desire. The reconciler still treats the
    /// container as desired-running for alerting purposes, it just won't
    /// auto-restart.
    pub fn desires_running(&self) -> bool {
        if self.has_label("orca.skip", "true") {
            return false;
        }
        self.restart_policy.desires_running()
    }

    /// True when `key` is present with value `value`.
    pub fn has_label(&self, key: &str, value: &str) -> bool {
        self.labels.iter().any(|(k, v)| k == key && v == value)
    }

    /// Lookup label value by key.
    pub fn label(&self, key: &str) -> Option<&str> {
        self.labels
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.as_str())
    }
}

// ── Adapter trait ──────────────────────────────────────────────────────────

/// Per-runtime errors surfaced by [`RuntimeAdapter`].
///
/// Variants intentionally narrow: every concrete failure stuffs the raw
/// message into the matching variant. Adapters don't get to invent new
/// variants — they classify into these so the reconciler can match on
/// `NotFound` vs `Transport` etc. without runtime-specific knowledge.
#[derive(Debug, Error, Serialize, Deserialize)]
pub enum AdapterError {
    /// The runtime's binary / socket / API endpoint was reachable but
    /// returned no container with the requested id.
    #[error("container `{0}` not found")]
    NotFound(String),
    /// The runtime is unreachable (binary missing, socket down, API
    /// timeout). Distinguishes "operator killed docker" from "container
    /// missing".
    #[error("runtime unavailable: {0}")]
    Unavailable(String),
    /// The runtime reported a structural / parse error (unexpected JSON
    /// shape, unknown state string we couldn't classify even as
    /// [`ContainerState::Unknown`]).
    #[error("runtime returned malformed data: {0}")]
    Malformed(String),
    /// Catch-all transport / IO failure.
    #[error("transport error: {0}")]
    Transport(String),
    /// Runtime explicitly refused the operation (permission denied,
    /// container locked by another writer, etc.).
    #[error("operation refused: {0}")]
    Refused(String),
}

/// Filter shape for [`RuntimeAdapter::list`]. C2 adapters honor as many of
/// these as the underlying runtime supports cheaply; the rest are filtered
/// client-side after the fetch.
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize, schemars::JsonSchema)]
pub struct ListFilter {
    /// When true, includes stopped / exited / dead containers. Default is
    /// to fetch every container regardless of state (matches `docker ps -a`).
    pub all: bool,
    /// Only return containers whose labels match all of these `key=value`
    /// pairs.
    pub labels: Vec<(String, String)>,
}

/// Maximum number of log lines [`RuntimeAdapter::logs`] returns.
///
/// Modeled as a typed wrapper rather than a bare `u32` to make the call
/// sites' intent obvious and to prevent accidental misuse as a byte budget.
#[derive(Debug, Clone, Copy, serde::Serialize, serde::Deserialize, schemars::JsonSchema)]
pub struct LogTail(pub u32);

impl Default for LogTail {
    fn default() -> Self {
        Self(200)
    }
}

/// Result of a one-shot [`RuntimeAdapter::exec`]: the captured streams plus the
/// command's exit status. `stdout`/`stderr` are best-effort UTF-8 (lossy);
/// `exit_code` is `None` only when the runtime couldn't report one (e.g. the
/// process was still attached when the stream closed).
#[derive::snake_aliases]
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ContainerExecOutput {
    /// Process exit code, when the runtime reported it.
    pub exit_code: Option<i64>,
    pub stdout: String,
    pub stderr: String,
}

/// Previous name of [`ContainerExecOutput`], kept until every out-of-tree plugin
/// has been rebuilt against the new name.
pub type ExecOutput = ContainerExecOutput;

/// The surface every runtime adapter implements. Methods are intentionally
/// the minimum set §2.1 and §2.2 need.
///
/// `kind()` exists so the reconciler can stamp [`Container::runtime`]
/// correctly when it stitches adapter results into the unified view, and so
/// log lines / notifications can name the responsible runtime without a
/// downcast.
#[orca_async]
pub trait RuntimeAdapter: Send + Sync {
    /// Which runtime this adapter speaks for.
    fn kind(&self) -> RuntimeKind;

    /// Return every container the runtime knows about, subject to `filter`.
    async fn list(&self, filter: &ListFilter) -> Result<Vec<Container>, AdapterError>;

    /// Fetch a single container by its runtime-native id.
    async fn inspect(&self, id: &str) -> Result<Container, AdapterError>;

    /// Start a stopped container. Idempotent against `Running` (return Ok).
    async fn start(&self, id: &str) -> Result<(), AdapterError>;

    /// Stop a running container. Idempotent against `Exited` / `Dead`.
    async fn stop(&self, id: &str) -> Result<(), AdapterError>;

    /// Restart in place. Adapters MAY implement this as `stop` then `start`
    /// when the runtime has no native restart primitive.
    async fn restart(&self, id: &str) -> Result<(), AdapterError>;

    /// Return up to `tail.0` recent log lines for `id`. Adapters that
    /// can't honor `tail` cheaply (e.g. lxc) MAY return more, but never less
    /// than requested when more are available.
    async fn logs(&self, id: &str, tail: LogTail) -> Result<String, AdapterError>;

    /// Run `cmd` inside the container/CT once and return its captured output.
    /// `stdin`, when `Some`, is fed to the process's standard input. This is a
    /// one-shot exec (no TTY, no interactive session) — the building block for
    /// `containers.exec` and, later, the migration engine's in-guest steps.
    ///
    /// Default returns [`AdapterError::Refused`] so a runtime without an exec
    /// path (or one not yet wired) fails loudly rather than silently no-oping.
    async fn exec(
        &self,
        _id: &str,
        _cmd: &[String],
        _stdin: Option<String>,
    ) -> Result<ContainerExecOutput, AdapterError> {
        Err(AdapterError::Refused(
            "exec not supported by this runtime adapter".into(),
        ))
    }

    /// Gather a per-container [`HostObservation`] for the breaker. The
    /// default returns an empty observation — only adapters whose
    /// runtime carries breaker-relevant out-of-band signals
    /// (currently lxc's `journalctl` tail) override it. `lxc_previous_state`
    /// is *not* the adapter's concern: the breaker owns cross-tick state
    /// in [`crate::breaker::BreakerRecord::last_observed_state`] and
    /// injects it inside [`crate::breaker::arm`]. Errors gathering the
    /// observation are intentionally swallowed in the override (logged
    /// via `tracing`) — a missing journal tail must not block a start.
    async fn observe(&self, _container: &Container) -> HostObservation {
        HostObservation::default()
    }

    /// Probe whether the container's userspace is responsive. Default
    /// returns [`Liveness::NotApplicable`] — only adapters with a way
    /// to reach inside the container override it. Implementations must
    /// respect a tight budget (≤5s) because the reconciler can call
    /// this every tick on every running container.
    ///
    /// The distinction this enables: `ContainerState::Running` is
    /// "runtime thinks it's up"; `Liveness::Live` is "userspace
    /// answered". A `Running` + `Wedged` container (PID 1 hung, ffprobe
    /// chewing CPU, no service ports responding) is the failure mode
    /// that motivated this surface — see [[feedback-api-first-liveness-exception]].
    async fn probe_liveness(&self, _container: &Container) -> Liveness {
        Liveness::NotApplicable
    }

    /// Hook returning a [`WedgeRecoverer`] for adapters that can attempt
    /// in-place recovery from a wedged container. Default: not
    /// supported (the reconciler will escalate straight to
    /// `containers.wedged_unrecoverable` after K detections).
    fn wedge_recoverer(&self) -> Option<&dyn WedgeRecoverer> {
        None
    }
}

/// Liveness observation produced by [`RuntimeAdapter::probe_liveness`].
///
/// Sibling to [`ContainerState`] — kept separate so "runtime says
/// running" and "userspace responded" remain distinguishable. The
/// reconciler keys auto-recovery off the `Wedged` value (see the
/// `wedge` module).
///
/// Lives in a side observation (not on `Container`) so existing
/// adapters don't have to learn a new field, and so the value isn't
/// stamped into wire payloads that don't need it.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, JsonSchema, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum Liveness {
    /// Adapter has no liveness concept for this runtime, or the
    /// container isn't `Running` and the question doesn't apply.
    #[default]
    NotApplicable,
    /// Probe succeeded within budget — userspace answered.
    Live,
    /// Probe ran but exceeded its timeout — PID 1 wedged.
    Wedged,
    /// Probe failed for a non-timeout reason (spawn error, non-zero
    /// exit, container vanished during the probe). Treated as "do not
    /// act" by the reconciler — we don't escalate on a transient
    /// adapter glitch.
    Unknown,
}

impl Liveness {
    /// Stable short string used in tool output, log lines, and route
    /// matchers. Mirrors [`RuntimeKind::as_str`] / [`ContainerState`]
    /// shape.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::NotApplicable => "not_applicable",
            Self::Live => "live",
            Self::Wedged => "wedged",
            Self::Unknown => "unknown",
        }
    }
}

/// In-place recovery from a wedged container. Implementations live on
/// the same adapter (returned via [`RuntimeAdapter::wedge_recoverer`])
/// so a single instance answers both "is it wedged?" and "fix it."
///
/// `attempt_unwedge` returns `Ok` only when the implementation
/// believes recovery has been attempted to completion — the caller
/// re-probes liveness to decide whether the container actually came
/// back. The split keeps "I tried" separate from "it worked" so the
/// state machine can distinguish failed RPCs from successful RPCs
/// that didn't unstick the container.
#[orca_async]
pub trait WedgeRecoverer: Send + Sync {
    /// Attempt to bring `container` back to a live state. Idempotent
    /// against an already-live container (return `Ok(())`).
    async fn attempt_unwedge(&self, container: &Container) -> Result<(), AdapterError>;
}

// ── Runtime detection ──────────────────────────────────────────────────────

/// Probe the local host for which runtimes are usable. Returns one entry per
/// runtime whose probe succeeded, in declaration order
/// (`Docker`, `Lxc`, `Podman`, `Nspawn`).
///
/// Probe signals — runtime is included when **any** is true and at least one
/// "executable" signal is true (binary on PATH or socket present):
///
/// - **Docker**: `docker` binary on PATH **and** a docker socket exists at
///   one of the known locations (`/var/run/docker.sock`,
///   `$HOME/.colima/default/docker.sock`).
/// - **Lxc**: `pct` (Proxmox) **or** `lxc-ls` binary on PATH.
/// - **Podman**: `podman` binary on PATH.
/// - **Nspawn**: `machinectl` **or** `systemd-nspawn` binary on PATH.
///
/// This is intentionally a cheap PATH/socket check, not a "make a real RPC"
/// liveness check. Liveness lives in the reconciler loop; detection is just
/// "should we wire this adapter at all on this host?".
///
/// Errors propagate from filesystem reads; we do not swallow them with
/// `.ok()` — a failure to read `$PATH` or `/var/run` is a real problem the
/// operator needs to see.
pub fn detect_available_runtimes() -> Result<Vec<RuntimeKind>, std::io::Error> {
    let mut out = Vec::new();

    if probe_docker()? {
        out.push(RuntimeKind::Docker);
    }
    if probe_lxc()? {
        out.push(RuntimeKind::Lxc);
    }
    if probe_podman()? {
        out.push(RuntimeKind::Podman);
    }
    if probe_nspawn()? {
        out.push(RuntimeKind::Nspawn);
    }

    Ok(out)
}

fn probe_docker() -> Result<bool, std::io::Error> {
    if !binary_on_path("docker")? {
        return Ok(false);
    }
    let candidates = ["/var/run/docker.sock", "/run/docker.sock"];
    for c in &candidates {
        if std::path::Path::new(c).exists() {
            return Ok(true);
        }
    }
    if let Ok(home) = std::env::var("HOME") {
        let colima = format!("{home}/.colima/default/docker.sock");
        if std::path::Path::new(&colima).exists() {
            return Ok(true);
        }
    }
    Ok(false)
}

fn probe_lxc() -> Result<bool, std::io::Error> {
    Ok(binary_on_path("pct")? || binary_on_path("lxc-ls")?)
}

fn probe_podman() -> Result<bool, std::io::Error> {
    binary_on_path("podman")
}

fn probe_nspawn() -> Result<bool, std::io::Error> {
    Ok(binary_on_path("machinectl")? || binary_on_path("systemd-nspawn")?)
}

/// Walks `$PATH` checking whether `name` resolves to an executable file. We
/// implement this rather than shelling out to `which` because (a) `which`
/// isn't guaranteed on minimal Unraid hosts and (b) we don't want to fork
/// a process just to answer a question we can answer with `stat()`.
pub(crate) fn binary_on_path(name: &str) -> Result<bool, std::io::Error> {
    let path = match std::env::var_os("PATH") {
        Some(p) => p,
        None => return Ok(false),
    };
    for dir in std::env::split_paths(&path) {
        let candidate = dir.join(name);
        match std::fs::metadata(&candidate) {
            Ok(meta) if meta.is_file() => return Ok(true),
            Ok(_) => continue,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            // `PermissionDenied` reading a $PATH entry is normal on locked-
            // down systems; treat it as "not here, keep looking" rather than
            // aborting the probe.
            Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => continue,
            Err(e) => return Err(e),
        }
    }
    Ok(false)
}

// ── Hostname capture ───────────────────────────────────────────────────────

/// Lightweight `hostname` lookup for stamping [`Container::host`]. Matches
/// the behavior of `system::host_identity::capture_hostname` — shells the
/// `hostname` binary, falls back to `"unknown"` if unavailable — without
/// taking a dep on the `system` crate (which depends on us indirectly).
///
/// Computed once per process via [`LazyLock`].
/// Public so container-runtime plugins (docker/…) can stamp `Container.host`
/// with the same host identity the core reconciler keys on.
pub fn local_hostname() -> &'static str {
    static HOSTNAME: LazyLock<String> = LazyLock::new(|| {
        let raw = std::process::Command::new("hostname")
            .output()
            .ok()
            .and_then(|o| String::from_utf8(o.stdout).ok())
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "unknown".to_string());
        // macOS appends `-2`, `-3`, ... on mDNS name collisions. Strip the
        // numeric suffix so the display name stays stable across flaps.
        let trimmed = raw.trim_end_matches('.');
        if let Some(idx) = trimmed.rfind('-') {
            let (head, tail) = trimmed.split_at(idx);
            let tail_digits = &tail[1..];
            if !tail_digits.is_empty() && tail_digits.chars().all(|c| c.is_ascii_digit()) {
                return head.to_string();
            }
        }
        trimmed.to_string()
    });
    HOSTNAME.as_str()
}

// ── Adapter registry ───────────────────────────────────────────────────────

/// One registry slot: the adapter plus the plugin backend name that registered
/// it (`None` for in-process registrations). The name lets the loader
/// deregister a specific plugin's adapter on unload — see [`deregister_adapter`].
struct AdapterEntry {
    name: Option<String>,
    adapter: Arc<dyn RuntimeAdapter>,
}

static REGISTRY: LazyLock<RwLock<Vec<AdapterEntry>>> = LazyLock::new(|| RwLock::new(Vec::new()));

/// Append `adapter` to the process-global adapter registry. Host bootstrap
/// calls this once per enabled adapter at daemon startup; tests call it from
/// inside `serial_test`-guarded blocks with [`reset_registry`].
pub fn register_adapter(adapter: Arc<dyn RuntimeAdapter>) {
    register_entry(None, adapter);
}

fn register_entry(name: Option<String>, adapter: Arc<dyn RuntimeAdapter>) {
    let mut reg = REGISTRY
        .write()
        .expect("containers adapter registry poisoned");
    let kind = adapter.kind();
    // One adapter per runtime kind. A re-register (hot-reload, daemon
    // restart-of-bootstrap) replaces the old entry instead of stacking
    // duplicates that would each get every list/inspect call.
    if let Some(slot) = reg.iter_mut().find(|a| a.adapter.kind() == kind) {
        *slot = AdapterEntry { name, adapter };
    } else {
        reg.push(AdapterEntry { name, adapter });
    }
}

/// Snapshot of currently-registered adapters. Cheap clone of an `Arc` per
/// adapter; the registry lock is held only for the duration of the read.
pub fn registered_adapters() -> Vec<Arc<dyn RuntimeAdapter>> {
    REGISTRY
        .read()
        .expect("containers adapter registry poisoned")
        .iter()
        .map(|e| e.adapter.clone())
        .collect()
}

/// Remove the adapter a plugin backend registered under `name`. Returns whether
/// an entry was removed. Called by the loader when a container-runtime plugin
/// unloads.
pub fn deregister_adapter(name: &str) -> bool {
    let mut reg = REGISTRY
        .write()
        .expect("containers adapter registry poisoned");
    let before = reg.len();
    reg.retain(|e| e.name.as_deref() != Some(name));
    before != reg.len()
}

/// Replace the entire registry contents with `adapters`. Intended for tests
/// and for host-bootstrap "rewire on config reload" flows where the new set
/// is computed atomically and shouldn't briefly overlap the old set.
pub fn replace_registry(adapters: Vec<Arc<dyn RuntimeAdapter>>) {
    let mut g = REGISTRY
        .write()
        .expect("containers adapter registry poisoned");
    *g = adapters
        .into_iter()
        .map(|adapter| AdapterEntry {
            name: None,
            adapter,
        })
        .collect();
}

/// Clear the registry. Tests use this to start from a known-empty state.
pub fn reset_registry() {
    REGISTRY
        .write()
        .expect("containers adapter registry poisoned")
        .clear();
}

/// Build the default adapter set for `detected`. One trait object per
/// detected runtime we have a C2 adapter for (docker + lxc/Proxmox today;
/// podman + nspawn return nothing until their adapters land).
///
/// Lives in `lib.rs` rather than `adapters/mod.rs` so the
/// `containers.list` tool can call it without forcing the adapter modules
/// into a particular path / re-export shape.
fn builtin_adapters_for(_detected: &[RuntimeKind]) -> Vec<Arc<dyn RuntimeAdapter>> {
    // Filled in once `mod adapters` is wired up — the Write order below
    // creates adapter files first, then this body is replaced to dispatch
    // on `_detected`.
    Vec::new()
}

// ── Tool: containers.list ──────────────────────────────────────────────────

/// Arguments for `containers.list`.
#[derive(clap::Args, Serialize, Deserialize, JsonSchema, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct ContainersListArgs {
    /// Restrict to one runtime. When unset, every detected runtime on this
    /// host contributes rows.
    #[arg(long)]
    pub runtime: Option<String>,
    /// Include stopped / exited / dead containers in addition to running.
    /// Defaults to true — the reconciler's whole point is acting on
    /// non-running rows.
    #[arg(long)]
    pub all: Option<bool>,
    /// Max items to return this page (clamped to [1, 200]; default 50).
    #[arg(long)]
    pub limit: Option<u32>,
    /// Opaque cursor from a previous page's `nextCursor`. Omit for the first page.
    #[arg(long)]
    pub cursor: Option<String>,
    /// Report the containers belonging to ONE system, by its id (the stable
    /// machine id) or its display name. Omit for this system.
    ///
    /// The system is the RESOURCE this names — "baldur's containers" — never a
    /// host selector. orca resolves the id to a route internally; the caller
    /// never says where to run (#647).
    #[arg(long)]
    pub system: Option<String>,
    /// Report containers across EVERY system in the mesh. Each row already
    /// carries the system it lives on.
    ///
    /// Opt-in, not the default: this fans out live to every system, which is
    /// exactly what the hot read paths are barred from doing. A caller that
    /// wants the fleet picture asks for it.
    #[arg(long)]
    pub all_systems: Option<bool>,
    /// Refused unless null. These args carry no `deny_unknown_fields`, so an
    /// ignored `id`, `peerId`, `peer` or `systemId` would answer with THIS
    /// system's containers when the caller meant another system's.
    #[serde(default, deserialize_with = "refuse_list_id", skip_serializing)]
    #[schemars(skip)]
    #[arg(skip)]
    pub id: Option<()>,
    #[serde(
        default,
        alias = "peer_id",
        deserialize_with = "refuse_peer_id",
        skip_serializing
    )]
    #[schemars(skip)]
    #[arg(skip)]
    pub peer_id: Option<()>,
    #[serde(default, deserialize_with = "refuse_peer", skip_serializing)]
    #[schemars(skip)]
    #[arg(skip)]
    pub peer: Option<()>,
    #[serde(
        default,
        alias = "system_id",
        deserialize_with = "refuse_system_id",
        skip_serializing
    )]
    #[schemars(skip)]
    #[arg(skip)]
    pub system_id: Option<()>,
}

/// Accept only null for a refused addressing key; anything else is a 400
/// naming the argument that addresses a system.
fn refuse_addressing<'de, D: serde::Deserializer<'de>>(
    d: D,
    key: &str,
) -> Result<Option<()>, D::Error> {
    match Option::<serde::de::IgnoredAny>::deserialize(d)? {
        None => Ok(None),
        Some(_) => Err(serde::de::Error::custom(format!(
            "`{key}` is not an argument of this verb: name the system with `system` \
             (its id or display name)"
        ))),
    }
}

fn refuse_list_id<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<()>, D::Error> {
    refuse_addressing(d, "id")
}

fn refuse_peer_id<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<()>, D::Error> {
    refuse_addressing(d, "peerId")
}

fn refuse_peer<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<()>, D::Error> {
    refuse_addressing(d, "peer")
}

fn refuse_system_id<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<()>, D::Error> {
    refuse_addressing(d, "systemId")
}

#[derive(Serialize, Deserialize, JsonSchema, Default, Debug)]
#[serde(rename_all = "camelCase")]
pub struct ContainersListOutput {
    /// Runtimes the local host successfully detected via the probe.
    pub runtimes: Vec<String>,
    /// Container rows aggregated across every registered adapter on this
    /// host, sorted by `(host, name)`.
    pub containers: Vec<Container>,
    /// Per-adapter failure rows. An adapter that errors during `list()` does
    /// not fail the whole tool — its kind + error message land here so the
    /// caller sees the partial picture explicitly.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub adapter_errors: Vec<AdapterListError>,
    /// Opaque cursor for the next page, or absent on the last page.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next_cursor: Option<String>,
    /// Total containers across all pages.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub total: Option<u64>,
    /// Systems that could not be asked during an `--all-systems` fan-out, one
    /// entry each. Recorded, never fatal: a fleet view missing one host is
    /// still worth having, but only if it says which host is missing. An empty
    /// list on a fan-out means every system answered.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub system_errors: Vec<String>,
}

/// One adapter's `list()` failure, recorded alongside the successful rows
/// from the other adapters so callers can render "docker is down, lxc has
/// 12 containers" without losing either side.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct AdapterListError {
    /// Runtime name (matches [`RuntimeKind::as_str`]).
    pub runtime: String,
    /// Human-readable error message — the `Display` form of [`AdapterError`].
    pub message: String,
}

/// List containers across every registered adapter on this host. When the
/// adapter registry is empty (no host bootstrap ran, no adapters wired in
/// tests), [`adapters::builtin_adapters`] is consulted as a fallback so the
/// tool is useful straight out of the box.
///
/// Sorted by `(host, name)`. Per-adapter failures land in
/// [`ContainersListOutput::adapter_errors`]; a single bad adapter never
/// aborts the call.
#[derive::orca_tool(domain = "container", verb = "list", role = "read", crate = ::macro_runtime)]
async fn containers_list(
    args: ContainersListArgs,
    ctx: &contract::ToolCtx,
) -> anyhow::Result<ContainersListOutput> {
    // `--system` and `--all-systems` are two ways of naming the same thing
    // twice; one answer would have to win silently, and the caller would not
    // know which.
    if args.system.is_some() && args.all_systems.unwrap_or(false) {
        anyhow::bail!("pass `--system <id>` or `--all-systems`, not both");
    }
    if args.all_systems.unwrap_or(false) {
        return list_every_system(args, ctx).await;
    }
    if let Some(sel) = args
        .system
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        && let owner::Answers::Owner(peer) = owner::resolve_system(sel, ctx).await?
    {
        // Ask that system about ITSELF. The selector is cleared so a name it
        // does not recognise cannot bounce onward: a resolution loop is a
        // worse failure than a clear miss.
        let remote = ContainersListArgs {
            system: None,
            ..args
        };
        return exec_list_at(&peer, remote, ctx).await;
    }
    list_locally(args).await
}

/// Run `container.list` on one system over the mesh, preserving the caller's
/// filters. Separate from the owner search's bare probe because this forwards
/// the real arguments — a `--runtime` filter the caller asked for must survive
/// the hop, or the answer is about a different question.
///
/// The dispatch itself is `contract::fanout::exec_at`: the encode/name/decode
/// steps are identical for every domain that fans out, and were duplicated
/// here and in `backup`.
async fn exec_list_at(
    peer: &str,
    args: ContainersListArgs,
    ctx: &contract::ToolCtx,
) -> anyhow::Result<ContainersListOutput> {
    contract::fanout::exec_at::<ContainersList>(peer, &args, ctx).await
}

/// Every container in the mesh, gathered concurrently.
///
/// Paging is applied ONCE, over the merged set, so a page is a page of the
/// fleet rather than of whichever system answered first. A system that cannot
/// be asked lands in `system_errors` and the rest of the picture still
/// returns — one unreachable host must not hide the containers on the others.
async fn list_every_system(
    args: ContainersListArgs,
    ctx: &contract::ToolCtx,
) -> anyhow::Result<ContainersListOutput> {
    let systems = owner::all_systems(ctx).await;
    let local_args = ContainersListArgs {
        system: None,
        all_systems: None,
        // Page the merged set, not each system's slice.
        limit: None,
        cursor: None,
        ..args
    };
    let mut local = list_locally(ContainersListArgs { ..local_args }).await?;

    let mut set = tokio::task::JoinSet::new();
    for (id, name) in systems.into_iter().filter(|(id, _)| !id.is_empty()) {
        let ctx = ctx.clone();
        set.spawn(async move {
            match owner::list_on(&id, &ctx).await {
                Ok(rows) => Ok(rows),
                Err(e) => Err(format!("{name}: {e:#}")),
            }
        });
    }
    let mut rows = std::mem::take(&mut local.containers);
    let mut system_errors = Vec::new();
    while let Some(joined) = set.join_next().await {
        match joined {
            Ok(Ok(mut got)) => rows.append(&mut got),
            Ok(Err(why)) => system_errors.push(why),
            Err(e) => system_errors.push(format!("fan-out task failed: {e}")),
        }
    }
    system_errors.sort();
    rows.sort_by(|a, b| a.host.cmp(&b.host).then_with(|| a.name.cmp(&b.name)));

    let page = contract::paging::Page::from_slice(
        rows,
        &contract::paging::PageParams {
            limit: args.limit,
            cursor: args.cursor,
        },
    );
    Ok(ContainersListOutput {
        containers: page.items,
        next_cursor: page.next_cursor,
        total: page.total,
        system_errors,
        ..local
    })
}

/// This system's own containers — the termination point every routed path
/// lands on.
async fn list_locally(args: ContainersListArgs) -> anyhow::Result<ContainersListOutput> {
    let detected = detect_available_runtimes()?;

    // Resolve the adapter set. Tests / bootstraps that called
    // [`register_adapter`] keep their wiring; otherwise fall back to the
    // built-ins keyed off the detection result.
    let mut adapters = registered_adapters();
    if adapters.is_empty() {
        adapters = builtin_adapters_for(&detected);
    }

    let filter = ListFilter {
        all: args.all.unwrap_or(true),
        labels: Vec::new(),
    };
    let runtime_filter = args.runtime.as_deref().map(str::to_ascii_lowercase);

    let mut rows: Vec<Container> = Vec::new();
    let mut errors: Vec<AdapterListError> = Vec::new();
    for adapter in adapters {
        let kind = adapter.kind();
        if let Some(want) = &runtime_filter
            && kind.as_str() != want
        {
            continue;
        }
        match adapter.list(&filter).await {
            Ok(mut got) => rows.append(&mut got),
            Err(e) => errors.push(AdapterListError {
                runtime: kind.as_str().to_string(),
                message: e.to_string(),
            }),
        }
    }

    rows.sort_by(|a, b| a.host.cmp(&b.host).then_with(|| a.name.cmp(&b.name)));

    let params = contract::paging::PageParams {
        limit: args.limit,
        cursor: args.cursor,
    };
    let page = contract::paging::Page::from_slice(rows, &params);
    Ok(ContainersListOutput {
        runtimes: detected
            .into_iter()
            .map(|k| k.as_str().to_string())
            .collect(),
        containers: page.items,
        adapter_errors: errors,
        next_cursor: page.next_cursor,
        total: page.total,
        system_errors: Vec::new(),
    })
}

// ── Tool: container.detail{view=logs} / container.create{action=exec} ──────

/// Resolve the single adapter that should service a `logs`/`exec` call for
/// `id`, honoring an explicit `runtime` when given. With a runtime filter,
/// matches that adapter; without one, requires exactly one registered adapter
/// so the target is unambiguous (the caller passes a runtime when several are
/// present). Mirrors `containers.list`'s registry-then-builtin fallback.
fn adapter_for(runtime: Option<&str>) -> anyhow::Result<Arc<dyn RuntimeAdapter>> {
    let detected = detect_available_runtimes()?;
    let mut adapters = registered_adapters();
    if adapters.is_empty() {
        adapters = builtin_adapters_for(&detected);
    }
    if let Some(want) = runtime {
        let want = want.to_ascii_lowercase();
        return adapters
            .into_iter()
            .find(|a| a.kind().as_str() == want)
            .ok_or_else(|| anyhow::anyhow!("no adapter for runtime `{want}` on this host"));
    }
    match adapters.len() {
        1 => Ok(adapters.into_iter().next().expect("len checked")),
        0 => Err(anyhow::anyhow!("no container runtime adapters available")),
        _ => Err(anyhow::anyhow!(
            "multiple runtimes present; pass --runtime to disambiguate"
        )),
    }
}

/// Which facet `container.detail` reports. `logs` (tail) is the first; more
/// views fold in here as the enum grows.
#[derive(
    Serialize, Deserialize, JsonSchema, Debug, Clone, Copy, PartialEq, Eq, Default, clap::ValueEnum,
)]
#[serde(rename_all = "camelCase")]
pub enum ContainerDetailView {
    #[default]
    Logs,
}

/// Arguments for `container.detail{view=logs}`.
#[derive(clap::Args, Serialize, Deserialize, JsonSchema, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct ContainerDetailArgs {
    /// Which facet to report. Defaults to `logs`.
    #[arg(long, value_enum, default_value = "logs")]
    #[serde(default)]
    pub view: ContainerDetailView,
    /// Container / CT id (docker id-or-name, lxc vmid).
    #[arg(long)]
    pub id: String,
    /// Which runtime owns the container. Optional when only one runtime is
    /// present on the host.
    #[arg(long)]
    pub runtime: Option<String>,
    /// Maximum number of recent log lines to return (default 200).
    #[arg(long)]
    pub tail: Option<u32>,
    /// The system this container lives on, by id or display name. Optional:
    /// orca finds the owner itself when this is omitted. Pass it to skip the
    /// search, or to disambiguate an id that exists on more than one system.
    ///
    /// Naming the system is addressing the container precisely, not choosing
    /// where to run (#647).
    #[arg(long)]
    pub system: Option<String>,
    /// Refused unless null, for the same reason as on `container.list`.
    #[serde(
        default,
        alias = "peer_id",
        deserialize_with = "refuse_peer_id",
        skip_serializing
    )]
    #[schemars(skip)]
    #[arg(skip)]
    pub peer_id: Option<()>,
    #[serde(default, deserialize_with = "refuse_peer", skip_serializing)]
    #[schemars(skip)]
    #[arg(skip)]
    pub peer: Option<()>,
    #[serde(
        default,
        alias = "system_id",
        deserialize_with = "refuse_system_id",
        skip_serializing
    )]
    #[schemars(skip)]
    #[arg(skip)]
    pub system_id: Option<()>,
}

#[derive(Serialize, Deserialize, JsonSchema, Default)]
#[serde(rename_all = "camelCase")]
pub struct ContainersLogsOutput {
    pub id: String,
    pub runtime: String,
    /// Combined stdout+stderr log body, newest-`tail` lines.
    pub logs: String,
}

/// Detail for a container. `view=logs` tails the container's logs, routing to
/// the owning runtime adapter (docker via the engine API, lxc via the CT's own
/// journal over `pct exec`). `remote_ok` is the default, so this works across
/// the mesh through `mesh/exec`.
#[derive::orca_tool(domain = "container", verb = "detail", role = "read", crate = ::macro_runtime)]
async fn container_detail(
    args: ContainerDetailArgs,
    ctx: &contract::ToolCtx,
) -> anyhow::Result<ContainersLogsOutput> {
    let ContainerDetailView::Logs = args.view;
    // An explicit `--system` is an instruction, not a hint: honor it without
    // looking locally, so naming a system can never be overridden by a local
    // container that happens to share the id.
    if let Some(sel) = args
        .system
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        if let owner::Answers::Owner(peer) = owner::resolve_system(sel, ctx).await? {
            // `system` is resolved away rather than forwarded, so the hop
            // terminates at the owner instead of bouncing onward.
            let remote = ContainerDetailArgs {
                system: None,
                ..args
            };
            return exec_detail_at(&peer, remote, ctx).await;
        }
        return detail_locally(args).await;
    }
    // Try HERE first. A local container costs no mesh traffic at all, and the
    // local attempt is the authoritative test of whether this system has it —
    // stronger than consulting a listing, which an adapter can under-report.
    // Searching the mesh is what a local MISS costs, never what a hit costs.
    let id = args.id.clone();
    let probe = ContainerDetailArgs {
        id: id.clone(),
        runtime: args.runtime.clone(),
        system: None,
        ..args
    };
    let local_err = match detail_locally(probe).await {
        Ok(out) => return Ok(out),
        Err(e) => e,
    };
    let args = ContainerDetailArgs {
        view: ContainerDetailView::Logs,
        id: id.clone(),
        runtime: args.runtime,
        tail: args.tail,
        system: None,
        ..Default::default()
    };
    match owner::find(&id, &[], ctx).await {
        owner::Found::On(peer) => exec_detail_at(&peer, args, ctx).await,
        // Nobody else has it either. The LOCAL failure is the real answer —
        // it says what actually went wrong here, where a generic "not found"
        // would bury an adapter error behind a search result.
        owner::Found::Locally | owner::Found::Missing { .. } => Err(local_err),
        other => Err(owner::unresolved(&id, &other)),
    }
}

/// Tail a container's logs on THIS system — the termination point every routed
/// path lands on.
async fn detail_locally(args: ContainerDetailArgs) -> anyhow::Result<ContainersLogsOutput> {
    let adapter = adapter_for(args.runtime.as_deref())?;
    let tail = args.tail.map(LogTail).unwrap_or_default();
    let logs = adapter.logs(&args.id, tail).await?;
    Ok(ContainersLogsOutput {
        id: args.id,
        runtime: adapter.kind().as_str().to_string(),
        logs,
    })
}

/// Run `container.detail` on one system over the mesh.
async fn exec_detail_at(
    peer: &str,
    args: ContainerDetailArgs,
    ctx: &contract::ToolCtx,
) -> anyhow::Result<ContainersLogsOutput> {
    let svc = ctx.service::<Arc<dyn contract::RemoteExec>>()?;
    #[allow(clippy::disallowed_types)]
    let payload = serde_json::to_value(&args)?;
    let value = svc
        .exec(
            peer,
            <ContainerDetail as contract::OrcaToolDef>::NAME,
            payload,
            ctx.caller(),
            ctx.correlation_id().map(str::to_string),
        )
        .await?;
    #[allow(clippy::disallowed_types)]
    Ok(serde_json::from_value(value)?)
}

/// The `container.create` action. `exec` is the only one — it keeps the
/// six-verb `create{action=…}` shape and the exec-specific deny-by-default
/// gating unchanged (this tool is admin-gated and mesh-exec dispatchable exactly
/// as `containers.exec` was; renaming the verb does not weaken either axis).
#[derive(
    clap::ValueEnum, Serialize, Deserialize, JsonSchema, Clone, Copy, Debug, PartialEq, Eq,
)]
#[serde(rename_all = "snake_case")]
pub enum ContainerCreateAction {
    /// Run a one-shot command inside a container/CT.
    Exec,
}

/// Arguments for `container.create{action=exec}`.
#[derive(clap::Args, Serialize, Deserialize, JsonSchema, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct ContainerCreateArgs {
    /// Which create action to run. `exec` is currently the only one.
    #[arg(long, value_enum)]
    pub action: Option<ContainerCreateAction>,
    /// Container / CT id (docker id-or-name, lxc vmid).
    #[arg(long)]
    pub id: String,
    /// Command + args to run inside the container, e.g. `--cmd sh --cmd -c
    /// --cmd "echo hi"`. The first element is the program.
    #[arg(long = "cmd")]
    pub cmd: Vec<String>,
    /// Which runtime owns the container. Optional when only one runtime is
    /// present on the host.
    #[arg(long)]
    pub runtime: Option<String>,
    /// Optional data fed to the command's standard input.
    #[arg(long)]
    pub stdin: Option<String>,
}

/// [MUTATES STATE] Run a one-shot command inside a container/CT and return its captured output
/// (`action=exec`). Routes to the owning runtime adapter (`docker exec` /
/// `pct exec`). The building block for operator shells and the migration
/// engine's in-guest steps.
#[derive::orca_tool(domain = "container", verb = "create", crate = ::macro_runtime)]
async fn container_create(
    args: ContainerCreateArgs,
    _ctx: &contract::ToolCtx,
) -> anyhow::Result<ContainerExecOutput> {
    let Some(ContainerCreateAction::Exec) = args.action else {
        anyhow::bail!("container.create requires action=exec");
    };
    if args.cmd.is_empty() {
        anyhow::bail!(
            "container.create action=exec requires at least one --cmd element (the program)"
        );
    }
    let adapter = adapter_for(args.runtime.as_deref())?;
    Ok(adapter.exec(&args.id, &args.cmd, args.stdin).await?)
}

// ── Tests ──────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn runtime_kind_strings_are_stable() {
        assert_eq!(RuntimeKind::Docker.as_str(), "docker");
        assert_eq!(RuntimeKind::Lxc.as_str(), "lxc");
        assert_eq!(RuntimeKind::Podman.as_str(), "podman");
        assert_eq!(RuntimeKind::Nspawn.as_str(), "nspawn");
    }

    #[test]
    fn restart_policy_desire_matches_2_1_rules() {
        assert!(RestartPolicy::UnlessStopped.desires_running());
        assert!(RestartPolicy::Always.desires_running());
        assert!(!RestartPolicy::No.desires_running());
        assert!(!RestartPolicy::OnFailure.desires_running());
    }

    fn sample_container(policy: RestartPolicy, labels: Vec<(&str, &str)>) -> Container {
        Container {
            id: "9c2f4a1b8e7d4c5fa1b2c3d4e5f60718".to_string(),
            name: "sabnzbd".to_string(),
            runtime: RuntimeKind::Docker,
            host: "charlie".to_string(),
            state: ContainerState::Created,
            health: contract::health::Health::Unknown,
            restart_policy: policy,
            image: Some("lscr.io/linuxserver/sabnzbd:latest".to_string()),
            labels: labels
                .into_iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect(),
            mounts: Vec::new(),
            ports: Vec::new(),
            started_at: None,
            finished_at: None,
            restart_count: 0,
            exit_code: None,
            startup: None,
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
        let detected = detect_available_runtimes().expect("probe should not fail");
        for k in &detected {
            assert!(!k.as_str().is_empty());
        }
    }

    #[test]
    fn startup_ordering_is_empty_when_all_fields_none() {
        assert!(StartupOrdering::default().is_empty());
        let so = StartupOrdering {
            order: Some(3),
            ..Default::default()
        };
        assert!(!so.is_empty());
    }

    /// Minimal adapter that records the last `logs`/`exec` call so the routing
    /// tools can be exercised without a live runtime.
    struct EchoAdapter {
        kind: RuntimeKind,
    }

    #[orca_async]
    impl RuntimeAdapter for EchoAdapter {
        fn kind(&self) -> RuntimeKind {
            self.kind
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
        async fn logs(&self, id: &str, tail: LogTail) -> Result<String, AdapterError> {
            Ok(format!("{}:{}:{}", self.kind.as_str(), id, tail.0))
        }
        async fn exec(
            &self,
            id: &str,
            cmd: &[String],
            _stdin: Option<String>,
        ) -> Result<ContainerExecOutput, AdapterError> {
            Ok(ContainerExecOutput {
                exit_code: Some(0),
                stdout: format!("{}:{}:{}", self.kind.as_str(), id, cmd.join(" ")),
                stderr: String::new(),
            })
        }
    }

    #[test]
    #[serial_test::serial]
    fn adapter_for_disambiguates_by_runtime_and_count() {
        reset_registry();
        // No adapters → explicit error.
        assert!(adapter_for(None).is_err());

        register_adapter(Arc::new(EchoAdapter {
            kind: RuntimeKind::Docker,
        }));
        // Single adapter → resolves without a runtime hint.
        assert_eq!(adapter_for(None).unwrap().kind(), RuntimeKind::Docker);

        register_adapter(Arc::new(EchoAdapter {
            kind: RuntimeKind::Lxc,
        }));
        // Two adapters → ambiguous without a hint, precise with one.
        assert!(adapter_for(None).is_err());
        assert_eq!(adapter_for(Some("lxc")).unwrap().kind(), RuntimeKind::Lxc);
        assert!(adapter_for(Some("podman")).is_err());
        reset_registry();
    }

    #[tokio::test]
    #[serial_test::serial]
    async fn logs_and_exec_route_to_the_named_runtime() {
        reset_registry();
        register_adapter(Arc::new(EchoAdapter {
            kind: RuntimeKind::Lxc,
        }));
        let adapter = adapter_for(Some("lxc")).unwrap();
        assert_eq!(adapter.logs("101", LogTail(5)).await.unwrap(), "lxc:101:5");
        let out = adapter
            .exec("101", &["echo".into(), "hi".into()], None)
            .await
            .unwrap();
        assert_eq!(out.stdout, "lxc:101:echo hi");
        assert_eq!(out.exit_code, Some(0));
        reset_registry();
    }

    // ── RuntimeKind / Liveness string round-trips ──────────────────────────

    #[test]
    fn runtime_kind_from_str_round_trips_every_variant() {
        for k in [
            RuntimeKind::Docker,
            RuntimeKind::Lxc,
            RuntimeKind::Podman,
            RuntimeKind::Nspawn,
        ] {
            assert_eq!(RuntimeKind::from_str(k.as_str()), Some(k));
        }
        assert_eq!(RuntimeKind::from_str("qemu"), None);
        assert_eq!(RuntimeKind::from_str(""), None);
    }

    #[test]
    fn liveness_as_str_and_default() {
        assert_eq!(Liveness::NotApplicable.as_str(), "not_applicable");
        assert_eq!(Liveness::Live.as_str(), "live");
        assert_eq!(Liveness::Wedged.as_str(), "wedged");
        assert_eq!(Liveness::Unknown.as_str(), "unknown");
        assert_eq!(Liveness::default(), Liveness::NotApplicable);
    }

    // ── Defaults ───────────────────────────────────────────────────────────

    #[test]
    fn log_tail_default_is_200() {
        assert_eq!(LogTail::default().0, 200);
    }

    #[test]
    fn exec_output_default_is_empty() {
        let out = ContainerExecOutput::default();
        assert_eq!(out.exit_code, None);
        assert!(out.stdout.is_empty());
        assert!(out.stderr.is_empty());
    }

    // ── AdapterError Display ───────────────────────────────────────────────

    #[test]
    fn adapter_error_display_messages() {
        assert_eq!(
            AdapterError::NotFound("101".into()).to_string(),
            "container `101` not found"
        );
        assert_eq!(
            AdapterError::Unavailable("socket down".into()).to_string(),
            "runtime unavailable: socket down"
        );
        assert_eq!(
            AdapterError::Malformed("bad json".into()).to_string(),
            "runtime returned malformed data: bad json"
        );
        assert_eq!(
            AdapterError::Transport("io".into()).to_string(),
            "transport error: io"
        );
        assert_eq!(
            AdapterError::Refused("locked".into()).to_string(),
            "operation refused: locked"
        );
    }

    // ── Container label helpers ────────────────────────────────────────────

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
        // `No` policy is not desired-running regardless of labels.
        assert!(!c.desires_running());
    }

    // ── Trait default methods (adapter that overrides nothing optional) ────

    struct BareAdapter;

    #[orca_async]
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
        // Default exec refuses loudly.
        let err = a.exec("1", &["sh".into()], None).await.unwrap_err();
        assert!(matches!(err, AdapterError::Refused(_)));
        assert!(err.to_string().contains("exec not supported"));

        let c = sample_container(RestartPolicy::No, Vec::new());
        // Default observe is empty.
        let obs = a.observe(&c).await;
        assert!(obs.lxc_journal_tail.is_none());
        assert!(obs.lxc_previous_state.is_none());
        // Default liveness is NotApplicable.
        assert_eq!(a.probe_liveness(&c).await, Liveness::NotApplicable);
        // No wedge recovery path by default.
        assert!(a.wedge_recoverer().is_none());
    }

    // ── Registry mechanics ─────────────────────────────────────────────────

    #[test]
    #[serial_test::serial]
    fn register_replaces_one_entry_per_kind() {
        reset_registry();
        register_adapter(Arc::new(EchoAdapter {
            kind: RuntimeKind::Docker,
        }));
        register_adapter(Arc::new(EchoAdapter {
            kind: RuntimeKind::Docker,
        }));
        // Re-registering the same kind replaces rather than stacks.
        assert_eq!(registered_adapters().len(), 1);
        register_adapter(Arc::new(EchoAdapter {
            kind: RuntimeKind::Lxc,
        }));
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
            Arc::new(EchoAdapter {
                kind: RuntimeKind::Docker,
            }),
        );
        register_adapter(Arc::new(EchoAdapter {
            kind: RuntimeKind::Lxc,
        }));
        // Unknown name removes nothing.
        assert!(!deregister_adapter("nope"));
        assert_eq!(registered_adapters().len(), 2);
        // Named entry is removed; the anonymous one survives.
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
        register_adapter(Arc::new(EchoAdapter {
            kind: RuntimeKind::Docker,
        }));
        replace_registry(vec![
            Arc::new(EchoAdapter {
                kind: RuntimeKind::Lxc,
            }),
            Arc::new(EchoAdapter {
                kind: RuntimeKind::Podman,
            }),
        ]);
        let kinds: Vec<_> = registered_adapters().iter().map(|a| a.kind()).collect();
        assert_eq!(kinds, vec![RuntimeKind::Lxc, RuntimeKind::Podman]);
        reset_registry();
    }

    // ── Hostname capture ───────────────────────────────────────────────────

    #[test]
    fn local_hostname_is_nonempty_and_trimmed() {
        let h = local_hostname();
        assert!(!h.is_empty());
        assert!(!h.ends_with('.'));
        assert!(!h.ends_with('\n'));
    }

    // ── containers.list / container.detail / container.create tools ────────

    fn tool_ctx() -> contract::ToolCtx {
        use contract::config::{Config, Model};
        contract::ToolCtx::new(Arc::new(Config {
            anthropic_api_key: None,
            lmstudio_url: String::new(),
            ollama_url: String::new(),
            default_model: Model::LMStudio {
                id: String::new(),
                url: String::new(),
            },
            app_dir: std::path::PathBuf::from("/tmp"),
            memory_root: std::path::PathBuf::from("/tmp"),
            db_path: std::path::PathBuf::from("/tmp/orca-containers-lib-test.db"),
            ports: Default::default(),
        }))
    }

    /// A mesh transport that records what it was asked and answers from a
    /// fixed script. Lets these tests assert WHERE a call went — the whole
    /// claim of #647 is about routing, and a test that only checks the
    /// returned value cannot tell a routed call from a local one.
    #[derive(Default)]
    struct SpyMesh {
        peers: Vec<contract::PeerRef>,
        /// Containers each peer reports, keyed by peer id. A peer absent from
        /// this map is UNREACHABLE — its `exec` fails.
        holdings: std::collections::BTreeMap<String, Vec<Container>>,
        /// `(peer, tool)` for every dispatched call, in order.
        calls: Arc<std::sync::Mutex<Vec<(String, String)>>>,
    }

    impl SpyMesh {
        fn ctx(self) -> contract::ToolCtx {
            let mut ctx = tool_ctx();
            ctx.register_service(Arc::new(self) as Arc<dyn contract::RemoteExec>);
            ctx
        }
    }

    #[macro_runtime::async_trait::async_trait]
    impl contract::RemoteExec for SpyMesh {
        async fn peers(&self) -> anyhow::Result<Vec<contract::PeerRef>> {
            Ok(self.peers.clone())
        }

        #[allow(clippy::disallowed_types)]
        async fn exec(
            &self,
            peer: &str,
            tool: &str,
            _args: serde_json::Value,
            _caller: Option<contract::CallerIdentity>,
            _correlation_id: Option<String>,
        ) -> anyhow::Result<serde_json::Value> {
            self.calls
                .lock()
                .expect("spy calls poisoned")
                .push((peer.to_string(), tool.to_string()));
            let Some(rows) = self.holdings.get(peer) else {
                anyhow::bail!("unreachable");
            };
            match tool {
                "container.list" => Ok(serde_json::to_value(ContainersListOutput {
                    runtimes: vec!["docker".into()],
                    containers: rows.clone(),
                    ..Default::default()
                })?),
                "container.detail" => Ok(serde_json::to_value(ContainersLogsOutput {
                    id: "routed".into(),
                    runtime: "docker".into(),
                    logs: format!("logs-from-{peer}"),
                })?),
                other => anyhow::bail!("spy has no script for `{other}`"),
            }
        }
    }

    fn peer(id: &str, name: &str, is_local: bool) -> contract::PeerRef {
        contract::PeerRef {
            id: id.to_string(),
            name: name.to_string(),
            is_local,
        }
    }

    /// Adapter returning a fixed set of rows, or an error, to drive the
    /// aggregation tool.
    struct RowsAdapter {
        kind: RuntimeKind,
        rows: Vec<Container>,
        fail: bool,
    }

    fn row(name: &str, host: &str, kind: RuntimeKind) -> Container {
        Container {
            id: format!("id-{name}"),
            name: name.to_string(),
            runtime: kind,
            host: host.to_string(),
            state: ContainerState::Running,
            health: contract::health::Health::Unknown,
            restart_policy: RestartPolicy::Always,
            image: None,
            labels: Vec::new(),
            mounts: Vec::new(),
            ports: Vec::new(),
            started_at: None,
            finished_at: None,
            restart_count: 0,
            exit_code: None,
            startup: None,
        }
    }

    #[orca_async]
    impl RuntimeAdapter for RowsAdapter {
        fn kind(&self) -> RuntimeKind {
            self.kind
        }
        async fn list(&self, _filter: &ListFilter) -> Result<Vec<Container>, AdapterError> {
            if self.fail {
                Err(AdapterError::Unavailable("boom".into()))
            } else {
                Ok(self.rows.clone())
            }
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
    #[serial_test::serial]
    async fn containers_list_aggregates_sorts_and_records_errors() {
        reset_registry();
        register_adapter(Arc::new(RowsAdapter {
            kind: RuntimeKind::Docker,
            rows: vec![
                row("zeta", "alpha", RuntimeKind::Docker),
                row("beta", "alpha", RuntimeKind::Docker),
            ],
            fail: false,
        }));
        register_adapter(Arc::new(RowsAdapter {
            kind: RuntimeKind::Lxc,
            rows: Vec::new(),
            fail: true,
        }));

        let out = containers_list(ContainersListArgs::default(), &tool_ctx())
            .await
            .unwrap();
        // Sorted by (host, name): beta before zeta.
        assert_eq!(
            out.containers
                .iter()
                .map(|c| c.name.as_str())
                .collect::<Vec<_>>(),
            vec!["beta", "zeta"]
        );
        // The failing lxc adapter is recorded, not fatal.
        assert_eq!(out.adapter_errors.len(), 1);
        assert_eq!(out.adapter_errors[0].runtime, "lxc");
        assert!(out.adapter_errors[0].message.contains("boom"));
        reset_registry();
    }

    #[tokio::test]
    #[serial_test::serial]
    async fn containers_list_runtime_filter_and_pagination() {
        reset_registry();
        register_adapter(Arc::new(RowsAdapter {
            kind: RuntimeKind::Docker,
            rows: vec![
                row("a", "h", RuntimeKind::Docker),
                row("b", "h", RuntimeKind::Docker),
            ],
            fail: false,
        }));
        register_adapter(Arc::new(RowsAdapter {
            kind: RuntimeKind::Lxc,
            rows: vec![row("c", "h", RuntimeKind::Lxc)],
            fail: false,
        }));

        // Runtime filter excludes the lxc rows entirely.
        let filtered = containers_list(
            ContainersListArgs {
                runtime: Some("Docker".into()),
                all: Some(true),
                limit: None,
                cursor: None,
                system: None,
                all_systems: None,
                ..Default::default()
            },
            &tool_ctx(),
        )
        .await
        .unwrap();
        assert_eq!(filtered.containers.len(), 2);
        assert!(
            filtered
                .containers
                .iter()
                .all(|c| c.runtime == RuntimeKind::Docker)
        );

        // A limit of 1 yields a next_cursor for the remaining rows.
        let paged = containers_list(
            ContainersListArgs {
                runtime: None,
                all: Some(true),
                limit: Some(1),
                cursor: None,
                system: None,
                all_systems: None,
                ..Default::default()
            },
            &tool_ctx(),
        )
        .await
        .unwrap();
        assert_eq!(paged.containers.len(), 1);
        assert!(paged.next_cursor.is_some());
        reset_registry();
    }

    // ── #647: a caller addresses the resource, never a host ───────────────

    #[tokio::test]
    #[serial_test::serial]
    async fn naming_another_system_routes_the_list_to_it() {
        reset_registry();
        register_adapter(Arc::new(RowsAdapter {
            kind: RuntimeKind::Docker,
            rows: vec![row("local-only", "thor", RuntimeKind::Docker)],
            fail: false,
        }));
        let calls = Arc::new(std::sync::Mutex::new(Vec::new()));
        let ctx = SpyMesh {
            peers: vec![peer("", "thor", true), peer("mid-baldur", "baldur", false)],
            holdings: [(
                "mid-baldur".to_string(),
                vec![row("sonarr", "baldur", RuntimeKind::Docker)],
            )]
            .into_iter()
            .collect(),
            calls: Arc::clone(&calls),
        }
        .ctx();

        let out = containers_list(
            ContainersListArgs {
                system: Some("baldur".into()),
                all: Some(true),
                ..Default::default()
            },
            &ctx,
        )
        .await
        .expect("routed list");

        // baldur's containers, not thor's — and the id is what got dialed,
        // even though the caller typed the display name.
        assert_eq!(out.containers.len(), 1);
        assert_eq!(out.containers[0].name, "sonarr");
        assert_eq!(
            *calls.lock().unwrap(),
            vec![("mid-baldur".to_string(), "container.list".to_string())]
        );
        reset_registry();
    }

    #[test]
    fn an_ignored_system_address_is_refused_not_answered_locally() {
        let thor = "019f9f7b-3333-7e40-9e30-4987d8d12dcb";
        for (key, args) in [
            ("`id`", serde_json::json!({ "id": thor })),
            ("`peerId`", serde_json::json!({ "peerId": thor })),
            ("`peerId`", serde_json::json!({ "peer_id": thor })),
            ("`peer`", serde_json::json!({ "peer": thor })),
            ("`systemId`", serde_json::json!({ "systemId": thor })),
            ("`systemId`", serde_json::json!({ "system_id": thor })),
        ] {
            let err = serde_json::from_value::<ContainersListArgs>(args)
                .err()
                .unwrap_or_else(|| panic!("{key} must be refused on container.list"));
            assert!(err.to_string().contains(key), "{err}");
            assert!(err.to_string().contains("`system`"), "{err}");
        }
        for (key, field) in [
            ("`peerId`", "peerId"),
            ("`peer`", "peer"),
            ("`systemId`", "systemId"),
        ] {
            let err = serde_json::from_value::<ContainerDetailArgs>(
                serde_json::json!({ "id": "sonarr", field: thor }),
            )
            .err()
            .unwrap_or_else(|| panic!("{key} must be refused on container.detail"));
            assert!(err.to_string().contains(key), "{err}");
        }

        // Null is what clients send for an unset optional; it addresses nothing.
        let args: ContainersListArgs = serde_json::from_value(
            serde_json::json!({ "id": null, "peerId": null, "peer": null, "systemId": null }),
        )
        .unwrap();
        assert!(args.id.is_none() && args.peer_id.is_none());
    }

    #[tokio::test]
    #[serial_test::serial]
    async fn a_system_id_from_the_wire_routes_the_list_to_it() {
        reset_registry();
        register_adapter(Arc::new(RowsAdapter {
            kind: RuntimeKind::Docker,
            rows: vec![row("local-only", "mint", RuntimeKind::Docker)],
            fail: false,
        }));
        let thor = "019f9f7b-3333-7e40-9e30-4987d8d12dcb";
        let calls = Arc::new(std::sync::Mutex::new(Vec::new()));
        let ctx = SpyMesh {
            peers: vec![peer("", "mint", true), peer(thor, "thor", false)],
            holdings: [(
                thor.to_string(),
                vec![row("plex", "thor", RuntimeKind::Docker)],
            )]
            .into_iter()
            .collect(),
            calls: Arc::clone(&calls),
        }
        .ctx();
        let args: ContainersListArgs =
            serde_json::from_value(serde_json::json!({ "system": thor })).unwrap();
        let out = containers_list(args, &ctx).await.expect("routed list");
        assert_eq!(out.containers.len(), 1);
        assert_eq!(out.containers[0].name, "plex");
        assert_eq!(
            *calls.lock().unwrap(),
            vec![(thor.to_string(), "container.list".to_string())]
        );
        reset_registry();
    }

    #[tokio::test]
    #[serial_test::serial]
    async fn naming_this_system_by_its_own_id_answers_here() {
        reset_registry();
        register_adapter(Arc::new(RowsAdapter {
            kind: RuntimeKind::Docker,
            rows: vec![row("local-only", "mint", RuntimeKind::Docker)],
            fail: false,
        }));
        let me = "019f9f7b-1111-7e40-9e30-4987d8d12dcb";
        let calls = Arc::new(std::sync::Mutex::new(Vec::new()));
        let ctx = SpyMesh {
            peers: vec![peer(me, "mint", true), peer("mid-baldur", "baldur", false)],
            holdings: Default::default(),
            calls: Arc::clone(&calls),
        }
        .ctx();

        let out = containers_list(
            ContainersListArgs {
                system: Some(me.into()),
                ..Default::default()
            },
            &ctx,
        )
        .await
        .expect("own id resolves to this system");

        assert_eq!(out.containers.len(), 1);
        assert_eq!(out.containers[0].name, "local-only");
        assert!(calls.lock().unwrap().is_empty(), "dialed itself");
        reset_registry();
    }

    #[tokio::test]
    #[serial_test::serial]
    async fn naming_this_system_answers_here_without_dialing_anyone() {
        reset_registry();
        register_adapter(Arc::new(RowsAdapter {
            kind: RuntimeKind::Docker,
            rows: vec![row("local-only", "thor", RuntimeKind::Docker)],
            fail: false,
        }));
        let calls = Arc::new(std::sync::Mutex::new(Vec::new()));
        let ctx = SpyMesh {
            peers: vec![peer("", "thor", true), peer("mid-baldur", "baldur", false)],
            holdings: Default::default(),
            calls: Arc::clone(&calls),
        }
        .ctx();

        let out = containers_list(
            ContainersListArgs {
                system: Some("thor".into()),
                all: Some(true),
                ..Default::default()
            },
            &ctx,
        )
        .await
        .expect("local list");

        assert_eq!(out.containers.len(), 1);
        // The termination case: a host must never dial itself over the mesh.
        assert!(calls.lock().unwrap().is_empty(), "dialed itself");
        reset_registry();
    }

    #[tokio::test]
    #[serial_test::serial]
    async fn an_unknown_system_is_refused_not_answered_locally() {
        reset_registry();
        register_adapter(Arc::new(RowsAdapter {
            kind: RuntimeKind::Docker,
            rows: vec![row("local-only", "thor", RuntimeKind::Docker)],
            fail: false,
        }));
        let ctx = SpyMesh {
            peers: vec![peer("", "thor", true)],
            ..Default::default()
        }
        .ctx();

        // Answering locally would report THIS host's containers as if they
        // were the named system's — the misapplication the whole module is
        // built to prevent.
        let err = containers_list(
            ContainersListArgs {
                system: Some("nowhere".into()),
                ..Default::default()
            },
            &ctx,
        )
        .await
        .expect_err("unknown system must not answer locally");
        assert!(err.to_string().contains("no system `nowhere`"), "{err}");
        reset_registry();
    }

    #[tokio::test]
    #[serial_test::serial]
    async fn a_fleet_view_names_the_systems_it_could_not_ask() {
        reset_registry();
        register_adapter(Arc::new(RowsAdapter {
            kind: RuntimeKind::Docker,
            rows: vec![row("here", "thor", RuntimeKind::Docker)],
            fail: false,
        }));
        let ctx = SpyMesh {
            peers: vec![
                peer("", "thor", true),
                peer("mid-baldur", "baldur", false),
                // No holdings entry: unreachable.
                peer("mid-freyr", "freyr", false),
            ],
            holdings: [(
                "mid-baldur".to_string(),
                vec![row("sonarr", "baldur", RuntimeKind::Docker)],
            )]
            .into_iter()
            .collect(),
            ..Default::default()
        }
        .ctx();

        let out = containers_list(
            ContainersListArgs {
                all_systems: Some(true),
                all: Some(true),
                ..Default::default()
            },
            &ctx,
        )
        .await
        .expect("fan-out");

        // The reachable systems' rows still come back...
        let names: Vec<&str> = out.containers.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, vec!["sonarr", "here"], "sorted by (host, name)");
        // ...and the gap is stated, not swallowed. A fleet view that silently
        // omits a host reads as "freyr has no containers".
        assert_eq!(out.system_errors.len(), 1, "{:?}", out.system_errors);
        assert!(
            out.system_errors[0].contains("freyr"),
            "{:?}",
            out.system_errors
        );
        reset_registry();
    }

    #[tokio::test]
    #[serial_test::serial]
    async fn one_system_or_all_of_them_but_not_both() {
        reset_registry();
        let err = containers_list(
            ContainersListArgs {
                system: Some("baldur".into()),
                all_systems: Some(true),
                ..Default::default()
            },
            &tool_ctx(),
        )
        .await
        .expect_err("contradictory scope must be refused");
        assert!(err.to_string().contains("not both"), "{err}");
    }

    #[tokio::test]
    #[serial_test::serial]
    async fn a_container_only_another_system_has_is_found_without_naming_one() {
        reset_registry();
        // This host's adapter knows nothing about `sonarr`.
        register_adapter(Arc::new(EchoAdapter {
            kind: RuntimeKind::Docker,
        }));
        let calls = Arc::new(std::sync::Mutex::new(Vec::new()));
        let ctx = SpyMesh {
            peers: vec![peer("", "thor", true), peer("mid-baldur", "baldur", false)],
            holdings: [(
                "mid-baldur".to_string(),
                vec![row("sonarr", "baldur", RuntimeKind::Docker)],
            )]
            .into_iter()
            .collect(),
            calls: Arc::clone(&calls),
        }
        .ctx();

        // EchoAdapter answers any id, so this exercises the ordering: a local
        // hit terminates and nothing is dialed.
        let out = container_detail(
            ContainerDetailArgs {
                view: ContainerDetailView::Logs,
                id: "id-sonarr".into(),
                runtime: None,
                tail: Some(3),
                system: None,
                ..Default::default()
            },
            &ctx,
        )
        .await
        .expect("detail");
        assert_eq!(out.logs, "docker:id-sonarr:3");
        assert!(
            calls.lock().unwrap().is_empty(),
            "a local hit must cost no mesh traffic"
        );
        reset_registry();
    }

    #[tokio::test]
    #[serial_test::serial]
    async fn a_local_miss_searches_the_mesh_and_routes_to_the_holder() {
        reset_registry();
        // No adapters at all: every local attempt fails, so the search runs.
        let calls = Arc::new(std::sync::Mutex::new(Vec::new()));
        let ctx = SpyMesh {
            peers: vec![peer("", "thor", true), peer("mid-baldur", "baldur", false)],
            holdings: [(
                "mid-baldur".to_string(),
                vec![row("sonarr", "baldur", RuntimeKind::Docker)],
            )]
            .into_iter()
            .collect(),
            calls: Arc::clone(&calls),
        }
        .ctx();

        let out = container_detail(
            ContainerDetailArgs {
                view: ContainerDetailView::Logs,
                id: "id-sonarr".into(),
                runtime: None,
                tail: None,
                system: None,
                ..Default::default()
            },
            &ctx,
        )
        .await
        .expect("routed detail");
        assert_eq!(out.logs, "logs-from-mid-baldur");
        // Searched, then fetched — both at the holder, neither named by the
        // caller.
        let seen = calls.lock().unwrap().clone();
        assert_eq!(
            seen,
            vec![
                ("mid-baldur".to_string(), "container.list".to_string()),
                ("mid-baldur".to_string(), "container.detail".to_string()),
            ]
        );
        reset_registry();
    }

    #[tokio::test]
    #[serial_test::serial]
    async fn a_standalone_system_with_no_mesh_still_answers_for_itself() {
        reset_registry();
        register_adapter(Arc::new(RowsAdapter {
            kind: RuntimeKind::Docker,
            rows: vec![row("here", "thor", RuntimeKind::Docker)],
            fail: false,
        }));
        // No transport registered at all — the shape of a non-meshed install.
        // It must keep working, not fail trying to resolve a roster.
        let out = containers_list(
            ContainersListArgs {
                system: Some("thor".into()),
                all: Some(true),
                ..Default::default()
            },
            &tool_ctx(),
        )
        .await
        .expect("standalone list");
        assert_eq!(out.containers.len(), 1);
        reset_registry();
    }

    #[tokio::test]
    #[serial_test::serial]
    async fn container_detail_tails_logs_via_adapter() {
        reset_registry();
        register_adapter(Arc::new(EchoAdapter {
            kind: RuntimeKind::Docker,
        }));
        let out = container_detail(
            ContainerDetailArgs {
                view: ContainerDetailView::Logs,
                id: "abc".into(),
                runtime: None,
                tail: Some(7),
                system: None,
                ..Default::default()
            },
            &tool_ctx(),
        )
        .await
        .unwrap();
        assert_eq!(out.id, "abc");
        assert_eq!(out.runtime, "docker");
        assert_eq!(out.logs, "docker:abc:7");
        reset_registry();
    }

    #[tokio::test]
    #[serial_test::serial]
    async fn container_create_validates_action_and_cmd() {
        reset_registry();
        register_adapter(Arc::new(EchoAdapter {
            kind: RuntimeKind::Docker,
        }));

        // Missing action.
        let err = container_create(ContainerCreateArgs::default(), &tool_ctx())
            .await
            .unwrap_err();
        assert!(err.to_string().contains("action=exec"));

        // Action present but empty cmd.
        let err = container_create(
            ContainerCreateArgs {
                action: Some(ContainerCreateAction::Exec),
                id: "abc".into(),
                cmd: Vec::new(),
                runtime: None,
                stdin: None,
            },
            &tool_ctx(),
        )
        .await
        .unwrap_err();
        assert!(err.to_string().contains("--cmd"));

        // Valid exec routes to the adapter.
        let out = container_create(
            ContainerCreateArgs {
                action: Some(ContainerCreateAction::Exec),
                id: "abc".into(),
                cmd: vec!["echo".into(), "hi".into()],
                runtime: Some("docker".into()),
                stdin: None,
            },
            &tool_ctx(),
        )
        .await
        .unwrap();
        assert_eq!(out.stdout, "docker:abc:echo hi");
        assert_eq!(out.exit_code, Some(0));
        reset_registry();
    }
}
