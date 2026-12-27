use derive::orca_async;
use schemars::JsonSchema;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::LazyLock;
use thiserror::Error;
use utils::json::JsonRpcValue;

#[derive(Debug, Clone, Copy, Serialize, Deserialize, JsonSchema, PartialEq, Eq, Hash)]
#[serde(rename_all = "lowercase")]
#[schemars(
    description = "Which container runtime backs an adapter / container row.\n\n`RuntimeKind` is the single discriminator the reconciler keys on when it picks a remediation primitive (e.g. `docker start` vs `pct start` vs `machinectl start`). Adding a new runtime in the future means adding a variant here, implementing [`RuntimeAdapter`] for it, and teaching [`detect_available_runtimes`] to probe for it."
)]
pub enum RuntimeKind {
    #[schemars(description = "Docker Engine / Moby (CLI today, Engine API later).")]
    Docker,
    #[schemars(description = "Proxmox / mainline LXC (`pct` / `lxc-ls`).")]
    Lxc,
    #[schemars(description = "Podman (rootless or rootful).")]
    Podman,
    #[schemars(description = "systemd-nspawn (`machinectl`).")]
    Nspawn,
}

impl RuntimeKind {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Docker => "docker",
            Self::Lxc => "lxc",
            Self::Podman => "podman",
            Self::Nspawn => "nspawn",
        }
    }

    #[must_use]
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "docker" => Some(Self::Docker),
            "lxc" => Some(Self::Lxc),
            "podman" => Some(Self::Podman),
            "nspawn" => Some(Self::Nspawn),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
#[schemars(
    description = "Restart policy as declared by the runtime, normalized across docker / lxc / podman / nspawn.\n\nThe reconciler treats `UnlessStopped` and `Always` as \"desired = running\" (§2.1 source of truth). `No` and `OnFailure` are read-only signals — the reconciler will not auto-restart these."
)]
pub enum RestartPolicy {
    #[schemars(description = "`--restart no` (docker), `lxc.start.auto=0` (lxc), etc.")]
    No,
    #[schemars(description = "`--restart on-failure[:max-retries]`.")]
    OnFailure,
    #[schemars(description = "`--restart unless-stopped`.")]
    UnlessStopped,
    #[schemars(description = "`--restart always`, `lxc.start.auto=1`.")]
    Always,
}

impl RestartPolicy {
    #[must_use]
    pub const fn desires_running(self) -> bool {
        matches!(self, Self::UnlessStopped | Self::Always)
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
#[schemars(
    description = "Observed lifecycle state, normalized across runtimes.\n\ndocker's full set (`created`, `restarting`, `running`, `removing`, `paused`, `exited`, `dead`) maps directly. lxc's `STOPPED`/`RUNNING`/`FROZEN`/`ABORTING`/ `STARTING`/`STOPPING` map to the closest equivalents."
)]
pub enum ContainerState {
    #[schemars(
        description = "Created but never started (docker `created`, lxc `STOPPED` for a freshly-created CT)."
    )]
    Created,
    #[schemars(description = "Mid-start.")]
    Starting,
    #[schemars(description = "Live and (per runtime) considered running.")]
    Running,
    #[schemars(description = "Paused / frozen.")]
    Paused,
    #[schemars(description = "Currently shutting down.")]
    Stopping,
    #[schemars(
        description = "Stopped after running. Distinguished from `Created` because the reconciler treats clean exits and crashloops differently (§2.1 auto-start vs circuit breaker)."
    )]
    Exited,
    #[schemars(
        description = "Runtime reports the container as dead / unrecoverable without re-creation."
    )]
    Dead,
    #[schemars(
        description = "Runtime returned a state string we have no mapping for. Recorded verbatim so operators can see what the raw value was — the reconciler treats this as \"do not act\" rather than guessing."
    )]
    Unknown,
}

#[derive::snake_aliases]
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
#[schemars(
    description = "One bind mount or volume on a container. The mount source is the key the mounts reconciler uses to build the (mount → dependents) edge for the dep graph ([[self-healing-reconciler.md]] §2.2)."
)]
pub struct ContainerMount {
    #[schemars(description = "Host-side path (docker `Source`, lxc `mp*` host part).")]
    pub source: PathBuf,
    #[schemars(description = "Container-side path.")]
    pub target: PathBuf,
    #[schemars(description = "True when the mount is read-only.")]
    pub read_only: bool,
}

#[derive::snake_aliases]
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
#[schemars(description = "One open published port (host:container, protocol).")]
pub struct ContainerPort {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        description = "Host address the port binds. Absent when the runtime did not report it."
    )]
    pub host_ip: Option<String>,
    pub host_port: u16,
    pub container_port: u16,
    #[schemars(
        description = "`\"tcp\"` / `\"udp\"`. Free-form to admit runtime-specific values without constraining the model prematurely."
    )]
    pub protocol: String,
}

#[derive::snake_aliases]
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
#[schemars(
    description = "Boot-time ordering declared by the runtime. Proxmox LXC `startup: order=N,up=M,down=K` is the motivating shape (§2.1, §2.2 dep ordering); docker has no equivalent and leaves every field `None`. Modeled as typed fields rather than a raw string so the reconciler can compare across runtimes without re-parsing."
)]
pub struct StartupOrdering {
    #[schemars(description = "Lower-first start order. Proxmox `startup: order=<N>`.")]
    pub order: Option<u32>,
    #[schemars(
        description = "Seconds to wait after starting this CT before the host considers it up enough to start the next ordered peer. Proxmox `up=<seconds>`."
    )]
    pub up_delay_secs: Option<u32>,
    #[schemars(
        description = "Seconds to wait after issuing shutdown before the host kills the CT. Proxmox `down=<seconds>`."
    )]
    pub down_delay_secs: Option<u32>,
}

impl StartupOrdering {
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.order.is_none() && self.up_delay_secs.is_none() && self.down_delay_secs.is_none()
    }
}

#[derive::snake_aliases]
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
#[schemars(
    description = "Normalized container row — the unit every adapter returns and every reconciler consumes.\n\nField selection is the §2.1 minimum needed to decide an action:\n\n- `id` / `name` / `runtime` / `host` — identity and dispatch.\n- `state` / `restart_policy` — auto-start decision.\n- `image` — surfaced for operator context and crashloop classification.\n- `labels` — `orca.skip`, `orca.heal=manual`, `orca.heal.drain=long`\n  gates live here (§2.1 + §2.2 active-write drain).\n- `mounts` — dep-graph input for the mounts reconciler.\n- `ports` — surfaced for inventory aggregation; not used by the §2.1\n  loop directly.\n- `started_at` / `finished_at` — crashloop window math (§2.1 circuit\n  breaker).\n- `restart_count` — same.\n- `exit_code` — distinguishes clean exit from crash for the breaker.\n- `startup` — boot ordering (LXC), feeds the §2.2 forward/reverse\n  restart sequence."
)]
pub struct Container {
    pub id: String,
    pub name: String,
    pub runtime: RuntimeKind,
    #[schemars(
        description = "Hostname of the machine running this container. Stamped by the adapter from the local host's identity at list time; downstream consumers (sort, inventory aggregator) key on this without an additional hop. Empty string is reserved for the \"unknown host\" case where the adapter couldn't determine its own hostname."
    )]
    pub host: String,
    pub state: ContainerState,
    #[serde(default)]
    #[schemars(
        description = "Operational health, populated by runtime adapters per the layered precedence rule in [`contract::health`]. Defaults to [`contract::health::Health::Unknown`] until an adapter reports."
    )]
    pub health: contract::health::Health,
    pub restart_policy: RestartPolicy,
    pub image: Option<String>,
    pub labels: Vec<(String, String)>,
    pub mounts: Vec<ContainerMount>,
    pub ports: Vec<ContainerPort>,
    #[schemars(description = "RFC 3339 timestamp the container last entered `Running`.")]
    pub started_at: Option<String>,
    #[schemars(description = "RFC 3339 timestamp the container last exited.")]
    pub finished_at: Option<String>,
    pub restart_count: u32,
    pub exit_code: Option<i32>,
    #[schemars(
        description = "Boot-time ordering hints (LXC only today). `None` when the runtime has no ordering primitive (docker)."
    )]
    pub startup: Option<StartupOrdering>,
}

impl Container {
    #[must_use]
    pub fn desires_running(&self) -> bool {
        if self.has_label("orca.skip", "true") {
            return false;
        }
        self.restart_policy.desires_running()
    }

    #[must_use]
    pub fn has_label(&self, key: &str, value: &str) -> bool {
        self.labels.iter().any(|(k, v)| k == key && v == value)
    }

    #[must_use]
    pub fn label(&self, key: &str) -> Option<&str> {
        self.labels
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.as_str())
    }
}

#[derive(Debug, Error, Serialize, Deserialize)]
pub enum AdapterError {
    #[error("container `{0}` not found")]
    NotFound(String),
    #[error("runtime unavailable: {0}")]
    Unavailable(String),
    #[error("runtime returned malformed data: {0}")]
    Malformed(String),
    #[error("transport error: {0}")]
    Transport(String),
    #[error("operation refused: {0}")]
    Refused(String),
}

#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize, schemars::JsonSchema)]
#[schemars(
    description = "Filter shape for [`RuntimeAdapter::list`]. C2 adapters honor as many of these as the underlying runtime supports cheaply; the rest are filtered client-side after the fetch."
)]
pub struct ListFilter {
    #[schemars(
        description = "When true, includes stopped / exited / dead containers. Default is to fetch every container regardless of state (matches `docker ps -a`)."
    )]
    pub all: bool,
    #[schemars(
        description = "Only return containers whose labels match all of these `key=value` pairs."
    )]
    pub labels: Vec<(String, String)>,
}

#[derive(Debug, Clone, Copy, serde::Serialize, serde::Deserialize, schemars::JsonSchema)]
#[schemars(
    description = "Maximum number of log lines [`RuntimeAdapter::logs`] returns.\n\nModeled as a typed wrapper rather than a bare `u32` to make the call sites' intent obvious and to prevent accidental misuse as a byte budget."
)]
pub struct LogTail(pub u32);

impl Default for LogTail {
    fn default() -> Self {
        Self(200)
    }
}

#[derive::snake_aliases]
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
#[schemars(
    description = "Result of a one-shot [`RuntimeAdapter::exec`]: the captured streams plus the command's exit status. `stdout`/`stderr` are best-effort UTF-8 (lossy); `exit_code` is `None` only when the runtime couldn't report one (e.g. the process was still attached when the stream closed)."
)]
pub struct ContainerExecOutput {
    #[schemars(description = "Process exit code, when the runtime reported it.")]
    pub exit_code: Option<i64>,
    pub stdout: String,
    pub stderr: String,
}

#[derive::snake_aliases]
#[derive(
    Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize, schemars::JsonSchema,
)]
#[serde(rename_all = "camelCase")]
#[schemars(
    description = "Result of [`RuntimeAdapter::prune_build_cache`] and [`RuntimeAdapter::prune_dangling_images`]: bytes reclaimed (or that would be, on a dry run) and the runtime-native ids of the entries removed or planned."
)]
pub struct PruneReport {
    pub reclaimed_bytes: u64,
    pub items: Vec<String>,
}

#[derive::snake_aliases]
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
#[schemars(
    description = "The engine-wide default for container logs: whether new containers get a size-bounded log."
)]
pub struct EngineLogPolicy {
    pub bounded: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub driver: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_size_mb: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_files: Option<u64>,
    #[schemars(description = "Where the engine keeps this setting, in its own words.")]
    pub detail: String,
}

#[derive::snake_aliases]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
#[schemars(description = "Bound the engine's default container log size.")]
pub struct EngineLogPolicySetArg {
    pub max_size_mb: u64,
    pub max_files: u64,
    #[schemars(
        description = "Restart the engine so the new default loads. Stops every container on a daemon engine."
    )]
    pub restart: bool,
    pub dry_run: bool,
}

#[derive::snake_aliases]
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct EngineLogPolicyChange {
    pub changed: bool,
    pub restart_required: bool,
    pub detail: String,
}

#[derive::snake_aliases]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
#[schemars(
    description = "Where one container's log lives on the host, and whether it was created with a size bound."
)]
pub struct ContainerLogFile {
    pub id: String,
    pub name: String,
    pub path: String,
    pub bounded: bool,
}

pub type ExecOutput = ContainerExecOutput;

#[orca_async]
pub trait RuntimeAdapter: Send + Sync {
    fn kind(&self) -> RuntimeKind;

    async fn list(&self, filter: &ListFilter) -> Result<Vec<Container>, AdapterError>;

    async fn inspect(&self, id: &str) -> Result<Container, AdapterError>;

    async fn start(&self, id: &str) -> Result<(), AdapterError>;

    async fn stop(&self, id: &str) -> Result<(), AdapterError>;

    async fn restart(&self, id: &str) -> Result<(), AdapterError>;

    async fn logs(&self, id: &str, tail: LogTail) -> Result<String, AdapterError>;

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

    fn supports_build_cache_prune(&self) -> bool {
        false
    }

    async fn prune_build_cache(
        &self,
        _keep_bytes: u64,
        _dry_run: bool,
    ) -> Result<PruneReport, AdapterError> {
        Err(AdapterError::Refused(
            "build-cache prune not supported by this runtime adapter".into(),
        ))
    }

    fn supports_dangling_image_prune(&self) -> bool {
        false
    }

    async fn prune_dangling_images(&self, _dry_run: bool) -> Result<PruneReport, AdapterError> {
        Err(AdapterError::Refused(
            "dangling-image prune not supported by this runtime adapter".into(),
        ))
    }

    async fn observe(&self, _container: &Container) -> HostObservation {
        HostObservation::default()
    }

    async fn probe_liveness(&self, _container: &Container) -> Liveness {
        Liveness::NotApplicable
    }

    fn wedge_recoverer(&self) -> Option<&dyn WedgeRecoverer> {
        None
    }

    fn supports_engine_log_policy(&self) -> bool {
        false
    }

    async fn engine_log_policy(&self) -> Result<EngineLogPolicy, AdapterError> {
        Err(AdapterError::Refused(
            "engine log policy not supported by this runtime adapter".into(),
        ))
    }

    async fn set_engine_log_policy(
        &self,
        _arg: &EngineLogPolicySetArg,
    ) -> Result<EngineLogPolicyChange, AdapterError> {
        Err(AdapterError::Refused(
            "engine log policy not supported by this runtime adapter".into(),
        ))
    }

    async fn container_log_files(&self) -> Result<Vec<ContainerLogFile>, AdapterError> {
        Err(AdapterError::Refused(
            "container log files not supported by this runtime adapter".into(),
        ))
    }

    fn supports_container_recreate(&self) -> bool {
        false
    }

    async fn recreate(&self, _id: &str) -> Result<(), AdapterError> {
        Err(AdapterError::Refused(
            "container recreate not supported by this runtime adapter".into(),
        ))
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, JsonSchema, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
#[schemars(
    description = "Liveness observation produced by [`RuntimeAdapter::probe_liveness`].\n\nSibling to [`ContainerState`] — kept separate so \"runtime says running\" and \"userspace responded\" remain distinguishable. The reconciler keys auto-recovery off the `Wedged` value (see the `wedge` module).\n\nLives in a side observation (not on `Container`) so existing adapters don't have to learn a new field, and so the value isn't stamped into wire payloads that don't need it."
)]
pub enum Liveness {
    #[default]
    #[schemars(
        description = "Adapter has no liveness concept for this runtime, or the container isn't `Running` and the question doesn't apply."
    )]
    NotApplicable,
    #[schemars(description = "Probe succeeded within budget — userspace answered.")]
    Live,
    #[schemars(description = "Probe ran but exceeded its timeout — PID 1 wedged.")]
    Wedged,
    #[schemars(
        description = "Probe failed for a non-timeout reason (spawn error, non-zero exit, container vanished during the probe). Treated as \"do not act\" by the reconciler — we don't escalate on a transient adapter glitch."
    )]
    Unknown,
}

impl Liveness {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::NotApplicable => "not_applicable",
            Self::Live => "live",
            Self::Wedged => "wedged",
            Self::Unknown => "unknown",
        }
    }
}

#[orca_async]
pub trait WedgeRecoverer: Send + Sync {
    async fn attempt_unwedge(&self, container: &Container) -> Result<(), AdapterError>;
}

pub fn local_hostname() -> &'static str {
    static HOSTNAME: LazyLock<String> = LazyLock::new(|| {
        let raw = rustix::system::uname()
            .nodename()
            .to_string_lossy()
            .trim()
            .to_owned();
        let raw = if raw.is_empty() {
            "unknown".to_owned()
        } else {
            raw
        };
        strip_mdns_collision_suffix(&raw).to_owned()
    });
    HOSTNAME.as_str()
}

fn strip_mdns_collision_suffix(name: &str) -> &str {
    let trimmed = name.trim_end_matches('.');
    if let Some((head, tail_digits)) = trimmed.rsplit_once('-')
        && !tail_digits.is_empty()
        && tail_digits.chars().all(|c| c.is_ascii_digit())
    {
        return head;
    }
    trimmed
}

#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct HostObservation {
    pub lxc_journal_tail: Option<String>,
    pub lxc_previous_state: Option<ContainerState>,
}

pub const CAP_WEDGE_RECOVER: &str = "wedge_recover";

pub const CAP_BUILD_CACHE_PRUNE: &str = "build_cache_prune";

pub const CAP_DANGLING_IMAGE_PRUNE: &str = "dangling_image_prune";

pub const CAP_ENGINE_LOG_POLICY: &str = "engine_log_policy";

pub const CAP_CONTAINER_RECREATE: &str = "container_recreate";

#[derive(Serialize, Deserialize, Debug)]
pub struct IdArg {
    pub id: String,
}

#[derive(Serialize, Deserialize, Debug)]
pub struct LogsArg {
    pub id: String,
    pub tail: LogTail,
}

#[derive(Serialize, Deserialize, Debug)]
pub struct ExecArg {
    pub id: String,
    pub cmd: Vec<String>,
    pub stdin: Option<String>,
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy)]
pub struct PruneBuildCacheArg {
    pub keep_bytes: u64,
    pub dry_run: bool,
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy)]
pub struct PruneDanglingImagesArg {
    pub dry_run: bool,
}

pub async fn dispatch_op(
    adapter: &dyn RuntimeAdapter,
    op: &str,
    args: JsonRpcValue,
) -> Result<JsonRpcValue, JsonRpcValue> {
    match op {
        "list" => respond(adapter.list(&decode(op, args)?).await),
        "inspect" => respond(adapter.inspect(&decode::<IdArg>(op, args)?.id).await),
        "start" => respond(adapter.start(&decode::<IdArg>(op, args)?.id).await),
        "stop" => respond(adapter.stop(&decode::<IdArg>(op, args)?.id).await),
        "restart" => respond(adapter.restart(&decode::<IdArg>(op, args)?.id).await),
        "logs" => {
            let a: LogsArg = decode(op, args)?;
            respond(adapter.logs(&a.id, a.tail).await)
        }
        "exec" => {
            let a: ExecArg = decode(op, args)?;
            respond(adapter.exec(&a.id, &a.cmd, a.stdin).await)
        }
        "prune_build_cache" => {
            let a: PruneBuildCacheArg = decode(op, args)?;
            respond(adapter.prune_build_cache(a.keep_bytes, a.dry_run).await)
        }
        "prune_dangling_images" => {
            let a: PruneDanglingImagesArg = decode(op, args)?;
            respond(adapter.prune_dangling_images(a.dry_run).await)
        }
        "engine_log_policy" => respond(adapter.engine_log_policy().await),
        "set_engine_log_policy" => {
            let a: EngineLogPolicySetArg = decode(op, args)?;
            respond(adapter.set_engine_log_policy(&a).await)
        }
        "container_log_files" => respond(adapter.container_log_files().await),
        "recreate" => respond(adapter.recreate(&decode::<IdArg>(op, args)?.id).await),
        "observe" => encode(&adapter.observe(&decode(op, args)?).await),
        "probe_liveness" => encode(&adapter.probe_liveness(&decode(op, args)?).await),
        "attempt_unwedge" => attempt_unwedge(adapter, decode(op, args)?).await,
        other => Err(encode_error(&AdapterError::Refused(format!(
            "unknown container_runtime op: {other}"
        )))),
    }
}

async fn attempt_unwedge(
    adapter: &dyn RuntimeAdapter,
    container: Container,
) -> Result<JsonRpcValue, JsonRpcValue> {
    match adapter.wedge_recoverer() {
        Some(r) => respond(r.attempt_unwedge(&container).await),
        None => Err(encode_error(&AdapterError::Refused(
            "wedge recovery not supported by this runtime adapter".into(),
        ))),
    }
}

fn decode<T: DeserializeOwned>(op: &str, args: JsonRpcValue) -> Result<T, JsonRpcValue> {
    serde_json::from_value(args)
        .map_err(|e| encode_error(&AdapterError::Malformed(format!("decode {op} args: {e}"))))
}

fn encode<T: Serialize>(v: &T) -> Result<JsonRpcValue, JsonRpcValue> {
    serde_json::to_value(v).map_err(|e| JsonRpcValue::String(format!("encode result: {e}")))
}

fn encode_error(e: &AdapterError) -> JsonRpcValue {
    serde_json::to_value(e).unwrap_or_else(|_| JsonRpcValue::String(e.to_string()))
}

fn respond<T: Serialize>(result: Result<T, AdapterError>) -> Result<JsonRpcValue, JsonRpcValue> {
    result
        .map_err(|e| encode_error(&e))
        .and_then(|v| encode(&v))
}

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

    #[test]
    fn startup_ordering_is_empty_when_all_fields_none() {
        assert!(StartupOrdering::default().is_empty());
        let so = StartupOrdering {
            order: Some(3),
            ..Default::default()
        };
        assert!(!so.is_empty());
    }

    #[test]
    fn runtime_kind_from_str_round_trips_every_variant() {
        for k in [
            RuntimeKind::Docker,
            RuntimeKind::Lxc,
            RuntimeKind::Podman,
            RuntimeKind::Nspawn,
        ] {
            assert_eq!(RuntimeKind::parse(k.as_str()), Some(k));
        }
        assert_eq!(RuntimeKind::parse("qemu"), None);
        assert_eq!(RuntimeKind::parse(""), None);
    }

    #[test]
    fn liveness_as_str_and_default() {
        assert_eq!(Liveness::NotApplicable.as_str(), "not_applicable");
        assert_eq!(Liveness::Live.as_str(), "live");
        assert_eq!(Liveness::Wedged.as_str(), "wedged");
        assert_eq!(Liveness::Unknown.as_str(), "unknown");
        assert_eq!(Liveness::default(), Liveness::NotApplicable);
    }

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

    #[test]
    fn local_hostname_is_nonempty_and_trimmed() {
        let h = local_hostname();
        assert!(!h.is_empty());
        assert!(!h.ends_with('.'));
        assert!(!h.ends_with('\n'));
    }
}
