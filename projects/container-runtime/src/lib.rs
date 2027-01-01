use serde::Serialize;
use serde::de::DeserializeOwned;
use std::path::PathBuf;
use std::sync::LazyLock;
use thiserror::Error;
use utils::json::JsonRpcValue;

#[orca::object(
    copy,
    eq,
    hash,
    rename_all = "lowercase",
    description = "Which container runtime backs an adapter / container row.\n\n`RuntimeKind` is the single discriminator the reconciler keys on when it picks a remediation primitive (e.g. `docker start` vs `pct start` vs `machinectl start`). Adding a new runtime in the future means adding a variant here, implementing [`RuntimeAdapter`] for it, and teaching [`detect_available_runtimes`] to probe for it."
)]
pub enum RuntimeKind {
    #[orca(description = "Docker Engine / Moby (CLI today, Engine API later).")]
    Docker,
    #[orca(description = "Proxmox / mainline LXC (`pct` / `lxc-ls`).")]
    Lxc,
    #[orca(description = "Podman (rootless or rootful).")]
    Podman,
    #[orca(description = "systemd-nspawn (`machinectl`).")]
    Nspawn,
}

#[orca::object(
    copy,
    eq,
    rename_all = "kebab-case",
    description = "Restart policy as declared by the runtime, normalized across docker / lxc / podman / nspawn.\n\nThe reconciler treats `UnlessStopped` and `Always` as \"desired = running\" (§2.1 source of truth). `No` and `OnFailure` are read-only signals — the reconciler will not auto-restart these."
)]
pub enum RestartPolicy {
    #[orca(description = "`--restart no` (docker), `lxc.start.auto=0` (lxc), etc.")]
    No,
    #[orca(description = "`--restart on-failure[:max-retries]`.")]
    OnFailure,
    #[orca(description = "`--restart unless-stopped`.")]
    UnlessStopped,
    #[orca(description = "`--restart always`, `lxc.start.auto=1`.")]
    Always,
}

impl RestartPolicy {
    #[must_use]
    pub const fn desires_running(self) -> bool {
        matches!(self, Self::UnlessStopped | Self::Always)
    }
}

#[orca::object(
    copy,
    eq,
    rename_all = "lowercase",
    description = "Observed lifecycle state, normalized across runtimes.\n\ndocker's full set (`created`, `restarting`, `running`, `removing`, `paused`, `exited`, `dead`) maps directly. lxc's `STOPPED`/`RUNNING`/`FROZEN`/`ABORTING`/ `STARTING`/`STOPPING` map to the closest equivalents."
)]
pub enum ContainerState {
    #[orca(
        description = "Created but never started (docker `created`, lxc `STOPPED` for a freshly-created CT)."
    )]
    Created,
    #[orca(description = "Mid-start.")]
    Starting,
    #[orca(description = "Live and (per runtime) considered running.")]
    Running,
    #[orca(description = "Paused / frozen.")]
    Paused,
    #[orca(description = "Currently shutting down.")]
    Stopping,
    #[orca(
        description = "Stopped after running. Distinguished from `Created` because the reconciler treats clean exits and crashloops differently (§2.1 auto-start vs circuit breaker)."
    )]
    Exited,
    #[orca(
        description = "Runtime reports the container as dead / unrecoverable without re-creation."
    )]
    Dead,
    #[orca(
        description = "Runtime returned a state string we have no mapping for. Recorded verbatim so operators can see what the raw value was — the reconciler treats this as \"do not act\" rather than guessing."
    )]
    Unknown,
}

#[orca::object(
    aliases = snake,
    eq,
    description = "One bind mount or volume on a container. The mount source is the key the mounts reconciler uses to build the (mount → dependents) edge for the dep graph ([[self-healing-reconciler.md]] §2.2).",
)]
pub struct ContainerMount {
    #[orca(description = "Host-side path (docker `Source`, lxc `mp*` host part).")]
    pub source: PathBuf,
    #[orca(description = "Container-side path.")]
    pub target: PathBuf,
    #[orca(description = "True when the mount is read-only.")]
    pub read_only: bool,
    #[orca(default)]
    pub source_class: MountSourceClass,
}

#[orca::object(
    copy,
    eq,
    default,
    rename_all = "kebab-case",
    description = "What a mount's source is on the host."
)]
pub enum MountSourceClass {
    Bind,
    Volume,
    Tmpfs,
    Device,
    #[default]
    #[orca(other)]
    Unknown,
}

impl MountSourceClass {
    #[must_use]
    pub const fn is_host_path(self) -> bool {
        matches!(self, Self::Bind | Self::Device | Self::Unknown)
    }
}

#[orca::object(
    copy,
    eq,
    default,
    rename_all = "lowercase",
    description = "The network namespace a container joins."
)]
pub enum NetworkMode {
    #[default]
    Bridge,
    Host,
    None,
}

#[orca::object(
    copy,
    eq,
    default,
    rename_all = "lowercase",
    description = "The pid namespace a container joins."
)]
pub enum PidMode {
    #[default]
    Private,
    Host,
}

#[orca::object(
    aliases = snake,
    eq,
    default,
    description = "A container's security-relevant settings, as its runtime reports them on inspect."
)]
pub struct ContainerSecurity {
    #[orca(default)]
    pub privileged: bool,
    #[orca(
        optional,
        description = "Configured user; absent means the image default, treated as root."
    )]
    pub user: Option<String>,
    #[orca(default)]
    pub cap_add: Vec<String>,
    #[orca(default)]
    pub network_mode: NetworkMode,
    #[orca(default)]
    pub pid_mode: PidMode,
}

#[orca::object(
    aliases = snake,
    eq,
    default,
    description = "Who a container engine's daemon runs as."
)]
pub struct DaemonSecurity {
    pub rootless: bool,
    #[orca(optional, description = "The daemon's user, e.g. `root` or `podman`.")]
    pub user: Option<String>,
}

#[orca::object(
    args,
    copy,
    eq,
    rename_all = "kebab-case",
    description = "One hardening change a runtime adapter applies to a workload or its engine."
)]
pub enum HardeningChange {
    ConvertToRootlessPodman,
    DropSocketMount,
    DropPrivileged,
    DropHostNetwork,
    DropHostPid,
    SetNonRootUser,
    DropCapability,
    MakeMountReadOnly,
    StopRootDaemon,
}

#[orca::object(
    aliases = snake,
    eq,
    description = "An approved hardening change for a runtime adapter to apply."
)]
pub struct HardenRequest {
    #[orca(
        optional,
        description = "The container id; absent for an engine-wide change."
    )]
    pub id: Option<String>,
    pub change: HardeningChange,
    #[orca(
        optional,
        description = "The socket, capability or mount source the change applies to."
    )]
    pub target: Option<String>,
    #[orca(
        optional,
        description = "The compose file or quadlet the workload is declared in."
    )]
    pub source_path: Option<PathBuf>,
}

#[orca::object(aliases = snake, eq, default)]
pub struct HardenOutcome {
    pub changed: bool,
    pub detail: String,
}

#[orca::object(
    aliases = snake,
    eq,
    description = "One open published port (host:container, protocol).",
)]
pub struct ContainerPort {
    #[orca(
        optional,
        description = "Host address the port binds. Absent when the runtime did not report it."
    )]
    pub host_ip: Option<String>,
    pub host_port: u16,
    pub container_port: u16,
    #[orca(
        description = "`\"tcp\"` / `\"udp\"`. Free-form to admit runtime-specific values without constraining the model prematurely."
    )]
    pub protocol: String,
}

#[orca::object(
    aliases = snake,
    copy,
    eq,
    default,
    description = "Boot-time ordering declared by the runtime. Proxmox LXC `startup: order=N,up=M,down=K` is the motivating shape (§2.1, §2.2 dep ordering); docker has no equivalent and leaves every field `None`. Modeled as typed fields rather than a raw string so the reconciler can compare across runtimes without re-parsing.",
)]
pub struct StartupOrdering {
    #[orca(description = "Lower-first start order. Proxmox `startup: order=<N>`.")]
    pub order: Option<u32>,
    #[orca(
        description = "Seconds to wait after starting this CT before the host considers it up enough to start the next ordered peer. Proxmox `up=<seconds>`."
    )]
    pub up_delay_secs: Option<u32>,
    #[orca(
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

#[orca::object(
    aliases = snake,
    description = "Normalized container row — the unit every adapter returns and every reconciler consumes.\n\nField selection is the §2.1 minimum needed to decide an action:\n\n- `id` / `name` / `runtime` / `host` — identity and dispatch.\n- `state` / `restart_policy` — auto-start decision.\n- `image` — surfaced for operator context and crashloop classification.\n- `labels` — `orca.skip`, `orca.heal=manual`, `orca.heal.drain=long`\n  gates live here (§2.1 + §2.2 active-write drain).\n- `mounts` — dep-graph input for the mounts reconciler.\n- `ports` — surfaced for inventory aggregation; not used by the §2.1\n  loop directly.\n- `started_at` / `finished_at` — crashloop window math (§2.1 circuit\n  breaker).\n- `restart_count` — same.\n- `exit_code` — distinguishes clean exit from crash for the breaker.\n- `startup` — boot ordering (LXC), feeds the §2.2 forward/reverse\n  restart sequence.",
)]
pub struct Container {
    pub id: String,
    pub name: String,
    pub runtime: RuntimeKind,
    #[orca(
        description = "Hostname of the machine running this container. Stamped by the adapter from the local host's identity at list time; downstream consumers (sort, inventory aggregator) key on this without an additional hop. Empty string is reserved for the \"unknown host\" case where the adapter couldn't determine its own hostname."
    )]
    pub host: String,
    pub state: ContainerState,
    #[orca(
        default,
        description = "Operational health, populated by runtime adapters per the layered precedence rule in [`contract::health`]. Defaults to [`contract::health::Health::Unknown`] until an adapter reports."
    )]
    pub health: contract::health::Health,
    pub restart_policy: RestartPolicy,
    pub image: Option<String>,
    pub labels: Vec<(String, String)>,
    pub mounts: Vec<ContainerMount>,
    pub ports: Vec<ContainerPort>,
    #[orca(description = "RFC 3339 timestamp the container last entered `Running`.")]
    pub started_at: Option<String>,
    #[orca(description = "RFC 3339 timestamp the container last exited.")]
    pub finished_at: Option<String>,
    pub restart_count: u32,
    pub exit_code: Option<i32>,
    #[orca(
        description = "Boot-time ordering hints (LXC only today). `None` when the runtime has no ordering primitive (docker)."
    )]
    pub startup: Option<StartupOrdering>,
    #[orca(default)]
    pub security: ContainerSecurity,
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

#[orca::object(no_schema, verbatim, no_clone)]
#[derive(Error)]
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

#[orca::object(
    default,
    verbatim,
    description = "Filter shape for [`RuntimeAdapter::list`]. C2 adapters honor as many of these as the underlying runtime supports cheaply; the rest are filtered client-side after the fetch."
)]
pub struct ListFilter {
    #[orca(
        description = "When true, includes stopped / exited / dead containers. Default is to fetch every container regardless of state (matches `docker ps -a`)."
    )]
    pub all: bool,
    #[orca(
        description = "Only return containers whose labels match all of these `key=value` pairs."
    )]
    pub labels: Vec<(String, String)>,
}

#[orca::object(
    copy,
    verbatim,
    description = "Maximum number of log lines [`RuntimeAdapter::logs`] returns.\n\nModeled as a typed wrapper rather than a bare `u32` to make the call sites' intent obvious and to prevent accidental misuse as a byte budget."
)]
pub struct LogTail(pub u32);

impl Default for LogTail {
    fn default() -> Self {
        Self(200)
    }
}

#[orca::object(
    aliases = snake,
    default,
    description = "Result of a one-shot [`RuntimeAdapter::exec`]: the captured streams plus the command's exit status. `stdout`/`stderr` are best-effort UTF-8 (lossy); `exit_code` is `None` only when the runtime couldn't report one (e.g. the process was still attached when the stream closed).",
)]
pub struct ContainerExecOutput {
    #[orca(description = "Process exit code, when the runtime reported it.")]
    pub exit_code: Option<i64>,
    pub stdout: String,
    pub stderr: String,
}

#[orca::object(
    aliases = snake,
    eq,
    default,
    description = "The engine-wide default for container logs: whether new containers get a size-bounded log.",
)]
pub struct EngineLogPolicy {
    pub bounded: bool,
    #[orca(optional)]
    pub driver: Option<String>,
    #[orca(optional)]
    pub max_size_mb: Option<u64>,
    #[orca(optional)]
    pub max_files: Option<u64>,
    #[orca(description = "Where the engine keeps this setting, in its own words.")]
    pub detail: String,
}

#[orca::object(
    aliases = snake,
    copy,
    eq,
    default,
    description = "Bound the engine's default container log size.",
)]
pub struct EngineLogPolicySetArg {
    pub max_size_mb: u64,
    pub max_files: u64,
    #[orca(
        description = "Restart the engine so the new default loads. Stops every container on a daemon engine."
    )]
    pub restart: bool,
    pub dry_run: bool,
}

#[orca::object(aliases = snake, eq, default)]
pub struct EngineLogPolicyChange {
    pub changed: bool,
    pub restart_required: bool,
    pub detail: String,
}

#[orca::object(
    aliases = snake,
    eq,
    description = "Where one container's log lives on the host, and whether it was created with a size bound.",
)]
pub struct ContainerLogFile {
    pub id: String,
    pub name: String,
    pub path: String,
    pub bounded: bool,
}

pub type ExecOutput = ContainerExecOutput;

pub const DOMAIN: &str = "container_runtime";

#[orca::seam(
    description = "Runs and inspects containers on one container engine.",
    boxed,
    path = contract::seam,
    feature = "in-process",
    domain = DOMAIN,
    feeds = "workloads",
    state(
        kind: RuntimeKind = seam_proxy::runtime_kind?,
        capabilities: Vec<String> = seam_proxy::capabilities,
    ),
    before = seam_proxy::note_op,
    reply = seam_proxy::forget_changed_listings,
    failed = seam_proxy::forget_listings_changed_by,
    map_err = seam_proxy::adapter_error,
)]
pub trait RuntimeAdapter: Send + Sync {
    fn kind(&self) -> RuntimeKind;

    async fn list(&self, filter: &ListFilter) -> Result<Vec<Container>, AdapterError>;

    #[orca(named)]
    async fn inspect(&self, id: &str) -> Result<Container, AdapterError>;

    #[orca(named)]
    async fn start(&self, id: &str) -> Result<(), AdapterError>;

    #[orca(named)]
    async fn stop(&self, id: &str) -> Result<(), AdapterError>;

    #[orca(named)]
    async fn restart(&self, id: &str) -> Result<(), AdapterError>;

    async fn logs(&self, id: &str, tail: LogTail) -> Result<String, AdapterError>;

    #[orca(proxy)]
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

    #[orca(or_default)]
    async fn observe(&self, _container: &Container) -> HostObservation {
        HostObservation::default()
    }

    #[orca(or_else = |_| Liveness::Unknown)]
    async fn probe_liveness(&self, _container: &Container) -> Liveness {
        Liveness::NotApplicable
    }

    #[orca(with = seam_proxy::wedge_recoverer)]
    fn wedge_recoverer(&self) -> Option<&dyn WedgeRecoverer> {
        None
    }

    #[orca(with = seam_proxy::supports_engine_log_policy)]
    fn supports_engine_log_policy(&self) -> bool {
        false
    }

    #[orca(proxy)]
    async fn engine_log_policy(&self) -> Result<EngineLogPolicy, AdapterError> {
        Err(AdapterError::Refused(
            "engine log policy not supported by this runtime adapter".into(),
        ))
    }

    #[orca(proxy)]
    async fn set_engine_log_policy(
        &self,
        _arg: &EngineLogPolicySetArg,
    ) -> Result<EngineLogPolicyChange, AdapterError> {
        Err(AdapterError::Refused(
            "engine log policy not supported by this runtime adapter".into(),
        ))
    }

    #[orca(proxy)]
    async fn container_log_files(&self) -> Result<Vec<ContainerLogFile>, AdapterError> {
        Err(AdapterError::Refused(
            "container log files not supported by this runtime adapter".into(),
        ))
    }

    #[orca(proxy)]
    async fn daemon_security(&self) -> Result<DaemonSecurity, AdapterError> {
        Err(AdapterError::Refused(
            "daemon security not reported by this runtime adapter".into(),
        ))
    }

    #[orca(proxy)]
    async fn harden(&self, _req: &HardenRequest) -> Result<HardenOutcome, AdapterError> {
        Err(AdapterError::Refused(
            "hardening not supported by this runtime adapter".into(),
        ))
    }

    #[orca(with = seam_proxy::supports_container_recreate)]
    fn supports_container_recreate(&self) -> bool {
        false
    }

    #[orca(named)]
    async fn recreate(&self, _id: &str) -> Result<(), AdapterError> {
        Err(AdapterError::Refused(
            "container recreate not supported by this runtime adapter".into(),
        ))
    }
}

#[orca::object(
    copy,
    eq,
    default,
    rename_all = "snake_case",
    description = "Liveness observation produced by [`RuntimeAdapter::probe_liveness`].\n\nSibling to [`ContainerState`] — kept separate so \"runtime says running\" and \"userspace responded\" remain distinguishable. The reconciler keys auto-recovery off the `Wedged` value (see the `wedge` module).\n\nLives in a side observation (not on `Container`) so existing adapters don't have to learn a new field, and so the value isn't stamped into wire payloads that don't need it."
)]
pub enum Liveness {
    #[default]
    #[orca(
        description = "Adapter has no liveness concept for this runtime, or the container isn't `Running` and the question doesn't apply."
    )]
    NotApplicable,
    #[orca(description = "Probe succeeded within budget — userspace answered.")]
    Live,
    #[orca(description = "Probe ran but exceeded its timeout — PID 1 wedged.")]
    Wedged,
    #[orca(
        description = "Probe failed for a non-timeout reason (spawn error, non-zero exit, container vanished during the probe). Treated as \"do not act\" by the reconciler — we don't escalate on a transient adapter glitch."
    )]
    Unknown,
}

#[orca::seam(
    description = "Recovers a container engine that has stopped answering.",
    boxed,
    path = contract::seam,
    feature = "in-process",
    domain = DOMAIN,
    feeds = "workloads",
    proxy = RuntimeAdapterProxy,
    before = seam_proxy::note_op,
    reply = seam_proxy::forget_changed_listings,
    failed = seam_proxy::forget_listings_changed_by,
    map_err = seam_proxy::adapter_error,
)]
pub trait WedgeRecoverer: Send + Sync {
    async fn attempt_unwedge(&self, container: &Container) -> Result<(), AdapterError>;
}

#[cfg(feature = "in-process")]
pub mod seam_proxy {
    use contract::seam::{SeamBinding, SeamCallError, anyhow};
    use serde::Deserialize;
    use utils::json::JsonRpcValue;

    use super::{
        AdapterError, CAP_CONTAINER_RECREATE, CAP_ENGINE_LOG_POLICY, CAP_WEDGE_RECOVER,
        RuntimeAdapterProxy, RuntimeKind, WedgeRecoverer,
    };

    pub(crate) fn runtime_kind(binding: &SeamBinding<'_>) -> contract::seam::Result<RuntimeKind> {
        let kind = &binding.def.kind;
        RuntimeKind::parse(kind)
            .map_err(|_| anyhow::anyhow!("unknown container runtime kind '{kind}'"))
    }

    pub(crate) fn capabilities(binding: &SeamBinding<'_>) -> Vec<String> {
        binding.def.capabilities.clone()
    }

    fn advertises(proxy: &RuntimeAdapterProxy, capability: &str) -> bool {
        proxy.capabilities.iter().any(|c| c == capability)
    }

    pub(crate) fn wedge_recoverer(proxy: &RuntimeAdapterProxy) -> Option<&dyn WedgeRecoverer> {
        advertises(proxy, CAP_WEDGE_RECOVER).then_some(proxy)
    }

    pub(crate) fn supports_engine_log_policy(proxy: &RuntimeAdapterProxy) -> bool {
        advertises(proxy, CAP_ENGINE_LOG_POLICY)
    }

    pub(crate) fn supports_container_recreate(proxy: &RuntimeAdapterProxy) -> bool {
        advertises(proxy, CAP_CONTAINER_RECREATE)
    }

    pub const fn note_op(op: &'static str, _: &mut JsonRpcValue) -> Result<&'static str, String> {
        Ok(op)
    }

    pub fn forget_changed_listings(op: &&'static str, _: &mut JsonRpcValue) {
        forget_listings_changed_by(op);
    }

    pub fn forget_listings_changed_by(op: &&'static str) {
        if changes_containers(op) {
            contract::swr::forget_container_listings();
        }
    }

    #[must_use]
    pub fn changes_containers(op: &str) -> bool {
        matches!(
            op,
            "start"
                | "stop"
                | "restart"
                | "exec"
                | "attempt_unwedge"
                | "set_engine_log_policy"
                | "recreate"
                | "harden"
        )
    }

    #[must_use]
    pub fn adapter_error(error: SeamCallError) -> AdapterError {
        match error {
            SeamCallError::Encode { target, source } => {
                AdapterError::Malformed(format!("encode {} args: {source}", target.op))
            }
            SeamCallError::Decode { target, source, .. } => {
                AdapterError::Malformed(format!("decode {} result: {source}", target.op))
            }
            SeamCallError::Reply { raw, .. } => AdapterError::deserialize(&*raw)
                .unwrap_or_else(|_| AdapterError::Transport(contract::render_invoke_error(&raw))),
            SeamCallError::Transport { source, .. } => AdapterError::Transport(source.to_string()),
            SeamCallError::Rejected { reason, .. } => AdapterError::Transport(reason),
        }
    }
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

#[orca::object(default, verbatim)]
pub struct HostObservation {
    pub lxc_journal_tail: Option<String>,
    pub lxc_previous_state: Option<ContainerState>,
}

pub const CAP_WEDGE_RECOVER: &str = "wedge_recover";

pub const CAP_ENGINE_LOG_POLICY: &str = "engine_log_policy";

pub const CAP_CONTAINER_RECREATE: &str = "container_recreate";

#[orca::object(no_schema, verbatim, no_clone)]
pub struct IdArg {
    pub id: String,
}

#[orca::object(no_schema, verbatim, no_clone)]
pub struct LogsArg {
    pub id: String,
    pub tail: LogTail,
}

#[orca::object(no_schema, verbatim, no_clone)]
pub struct ExecArg {
    pub id: String,
    pub cmd: Vec<String>,
    pub stdin: Option<String>,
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
        "engine_log_policy" => respond(adapter.engine_log_policy().await),
        "set_engine_log_policy" => {
            let a: EngineLogPolicySetArg = decode(op, args)?;
            respond(adapter.set_engine_log_policy(&a).await)
        }
        "container_log_files" => respond(adapter.container_log_files().await),
        "recreate" => respond(adapter.recreate(&decode::<IdArg>(op, args)?.id).await),
        "daemon_security" => respond(adapter.daemon_security().await),
        "harden" => {
            let req: HardenRequest = decode(op, args)?;
            respond(adapter.harden(&req).await)
        }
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
            assert_eq!(RuntimeKind::parse(k.as_str()), Ok(k));
        }
        assert!(RuntimeKind::parse("qemu").is_err());
        assert!(RuntimeKind::parse("").is_err());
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
