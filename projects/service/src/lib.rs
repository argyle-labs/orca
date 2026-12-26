use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::sync::{Arc, LazyLock, PoisonError, RwLock};
#[cfg(feature = "in-process")]
use std::time::{SystemTime, UNIX_EPOCH};
use thiserror::Error;
#[cfg(feature = "in-process")]
use tokio::process::Command;
use utils::op_wire::{decode_args, encode_reply, op_failed};

pub use contract::BoxFuture;

pub use deploy_target::{EnvVar, Mount, Runtime, WorkloadSpec};

pub use utils::route::{Route, Routes};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
#[schemars(
    description = "The lifecycle operations a backend advertises it supports. Consumers branch on capability before invoking. `Deploy` means the backend can produce a [`WorkloadSpec`] (i.e. it runs as a container/VM via a deploy target); device/host-only services (mikrotik, a host UPS daemon) omit it."
)]
pub enum ServiceCapability {
    Deploy,
    Backup,
    Restore,
    Configure,
    Status,
}

impl ServiceCapability {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Deploy => "deploy",
            Self::Backup => "backup",
            Self::Restore => "restore",
            Self::Configure => "configure",
            Self::Status => "status",
        }
    }

    pub fn parse(s: &str) -> Result<Self, ServiceError> {
        match s {
            "deploy" => Ok(Self::Deploy),
            "backup" => Ok(Self::Backup),
            "restore" => Ok(Self::Restore),
            "configure" => Ok(Self::Configure),
            "status" => Ok(Self::Status),
            other => Err(ServiceError::Other(format!(
                "unknown service capability `{other}` — this plugin declares a capability \
             orca {orca} does not implement, which normally means it was built \
             against a newer orca than this host runs. Install a plugin release built \
             for this orca, or update orca first (#605).",
                orca = utils::build_info::version()
            ))),
        }
    }
}

pub fn parse_runtime(s: &str) -> Result<Runtime, ServiceError> {
    serde_json::from_str(&format!("\"{s}\""))
        .map_err(|_| ServiceError::Other(format!("unknown runtime `{s}`")))
}

#[must_use]
pub fn runtime_str(r: Runtime) -> String {
    serde_json::to_string(&r)
        .ok()
        .map(|s| s.trim_matches('"').to_owned())
        .unwrap_or_default()
}

#[derive::camel_aliases]
#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
#[schemars(
    description = "A backup artifact produced by [`ServiceBackend::backup`], restorable via [`ServiceBackend::restore`]. The path is on the deploy target's filesystem."
)]
pub struct BackupArtifact {
    pub service: String,
    pub instance: String,
    pub path: String,
    #[schemars(description = "Sortable `YYYYMMDD-HHMMSS` stamp.")]
    pub timestamp: String,
    #[serde(default)]
    pub size_bytes: u64,
    #[serde(default)]
    pub checksum: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
#[schemars(
    description = "Health/diagnostics result of [`ServiceBackend::status`].\n\nThis is how a plugin exposes ALL of its information through the single `service.*` surface (and therefore to the orca MCP) — no per-plugin tools. `healthy`/`detail` are the uniform summary every backend reports; `info` carries arbitrary, plugin-specific structured data (a jellyfin plugin puts its libraries + transcode health here, a homeassistant plugin its entities, an arr plugin its indexers/health) so rich reads survive the API-surface limit by riding the one generic verb instead of a bespoke tool."
)]
pub struct ServiceStatus {
    pub healthy: bool,
    #[serde(default)]
    pub detail: String,
    #[serde(default)]
    #[schemars(
        description = "Plugin-specific structured detail, surfaced through `service.status`. Fully typed (never opaque JSON): a tagged enum whose variants orca owns, one per data kind, so every shape is known."
    )]
    pub info: ServiceInfo,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema, Copy)]
#[serde(tag = "kind", rename_all = "snake_case")]
#[schemars(
    description = "Typed, plugin-specific `service.status` detail.\n\nHARD RULE: no opaque JSON anywhere — every plugin's rich data is modeled as a concrete typed variant here, owned centrally, so the full schema is always known. A variant is added as each rich plugin (jellyfin/plex media, homeassistant entities, arr indexers, …) is converted to the single surface. `None` is the default for backends that report only health."
)]
pub enum ServiceInfo {
    #[default]
    #[schemars(description = "Backend reported only health — no structured detail.")]
    None,
}

#[derive::snake_aliases]
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
#[schemars(
    description = "Descriptor row for `service.list` / topology — a backend's own self-report."
)]
pub struct ServiceProvider {
    pub name: String,
    #[schemars(
        description = "Runtimes this software can be placed on (via a matching deploy target)."
    )]
    pub runtimes: Vec<Runtime>,
    pub default_port: u16,
    pub endpoint: String,
    pub capabilities: Vec<ServiceCapability>,
}

#[derive(Debug, Error)]
pub enum ServiceError {
    #[error("transport error: {0}")]
    Transport(String),
    #[error("operation `{0}` not supported by service backend `{1}`")]
    Unsupported(String, String),
    #[error("service not found: {0}")]
    NotFound(String),
    #[error("{0}")]
    Other(String),
}

impl ServiceError {
    #[must_use]
    pub fn unimplemented(op: &str) -> Self {
        Self::Other(format!("`{op}` not yet implemented"))
    }

    #[cfg(feature = "in-process")]
    fn is_unimplemented_for(&self, op: &str) -> bool {
        let msg = self.to_string();
        msg.contains(&format!("`{op}` not yet implemented"))
            || msg.contains(&format!(".{op}` not yet implemented"))
    }
}

fn unimplemented_default(provider: &str, op: &str) -> ServiceError {
    ServiceError::unimplemented(&format!("{provider}.{op}"))
}

pub trait ServiceBackend: Send + Sync {
    fn provider(&self) -> &str;

    fn owner_plugin(&self) -> Option<&str> {
        None
    }

    fn runtimes(&self) -> Vec<Runtime>;

    fn default_port(&self) -> u16;

    fn capabilities(&self) -> Vec<ServiceCapability> {
        vec![
            ServiceCapability::Deploy,
            ServiceCapability::Backup,
            ServiceCapability::Restore,
            ServiceCapability::Configure,
            ServiceCapability::Status,
        ]
    }

    fn endpoint(&self) -> String {
        String::new()
    }

    fn data_paths(&self) -> Vec<String> {
        Vec::new()
    }

    fn backup_spec(&self) -> contract::backup::BackupSpec {
        contract::backup::BackupSpec::paths(self.data_paths())
    }

    fn descriptor(&self) -> ServiceProvider {
        ServiceProvider {
            name: self.provider().to_owned(),
            runtimes: self.runtimes(),
            default_port: self.default_port(),
            endpoint: self.endpoint(),
            capabilities: self.capabilities(),
        }
    }

    fn workload_spec<'a>(
        &'a self,
        _runtime: Runtime,
        _instance: &'a str,
        _routes: &'a Routes,
    ) -> BoxFuture<'a, Result<WorkloadSpec, ServiceError>> {
        let err = unimplemented_default(self.provider(), "workload_spec");
        Box::pin(async move { Err(err) })
    }

    #[cfg(feature = "in-process")]
    fn backup<'a>(
        &'a self,
        instance: &'a str,
        runtime: Option<Runtime>,
        method_name: Option<&'a str>,
    ) -> BoxFuture<'a, Result<BackupArtifact, ServiceError>> {
        let provider = self.provider().to_owned();
        let spec = self.backup_spec();
        let data_paths = self.data_paths();
        let runtimes = self.runtimes();
        Box::pin(async move {
            generic_backup(
                BackupFallbackCtx {
                    provider: &provider,
                    data_paths: &data_paths,
                    spec: &spec,
                    runtimes: &runtimes,
                },
                instance,
                runtime,
                method_name,
            )
            .await
        })
    }

    #[cfg(not(feature = "in-process"))]
    fn backup<'a>(
        &'a self,
        _instance: &'a str,
        _runtime: Option<Runtime>,
        _method_name: Option<&'a str>,
    ) -> BoxFuture<'a, Result<BackupArtifact, ServiceError>> {
        let err = unimplemented_default(self.provider(), "backup");
        Box::pin(async move { Err(err) })
    }

    #[cfg(feature = "in-process")]
    fn restore<'a>(
        &'a self,
        instance: &'a str,
        runtime: Option<Runtime>,
        method_name: Option<&'a str>,
        from: &'a BackupArtifact,
    ) -> BoxFuture<'a, Result<(), ServiceError>> {
        let provider = self.provider().to_owned();
        let spec = self.backup_spec();
        let data_paths = self.data_paths();
        let runtimes = self.runtimes();
        Box::pin(async move {
            generic_restore(
                BackupFallbackCtx {
                    provider: &provider,
                    data_paths: &data_paths,
                    spec: &spec,
                    runtimes: &runtimes,
                },
                instance,
                runtime,
                method_name,
                from,
            )
            .await
        })
    }

    #[cfg(not(feature = "in-process"))]
    fn restore<'a>(
        &'a self,
        _instance: &'a str,
        _runtime: Option<Runtime>,
        _method_name: Option<&'a str>,
        _from: &'a BackupArtifact,
    ) -> BoxFuture<'a, Result<(), ServiceError>> {
        let err = unimplemented_default(self.provider(), "restore");
        Box::pin(async move { Err(err) })
    }

    fn configure<'a>(
        &'a self,
        _instance: &'a str,
        _routes: &'a Routes,
        _config: &'a str,
    ) -> BoxFuture<'a, Result<(), ServiceError>> {
        let err = unimplemented_default(self.provider(), "configure");
        Box::pin(async move { Err(err) })
    }

    fn status<'a>(
        &'a self,
        _instance: &'a str,
        _routes: &'a Routes,
    ) -> BoxFuture<'a, Result<ServiceStatus, ServiceError>> {
        let err = unimplemented_default(self.provider(), "status");
        Box::pin(async move { Err(err) })
    }
}

static GLOBAL: LazyLock<RwLock<Vec<Arc<dyn ServiceBackend>>>> =
    LazyLock::new(|| RwLock::new(Vec::new()));

pub fn register_backend(backend: Arc<dyn ServiceBackend>) {
    let mut g = GLOBAL.write().unwrap_or_else(PoisonError::into_inner);
    let name = backend.provider().to_owned();
    if let Some(slot) = g.iter_mut().find(|b| b.provider() == name) {
        *slot = backend;
    } else {
        g.push(backend);
    }
}

pub fn backends() -> Vec<Arc<dyn ServiceBackend>> {
    GLOBAL
        .read()
        .unwrap_or_else(PoisonError::into_inner)
        .clone()
}

pub fn backend(name: &str) -> Option<Arc<dyn ServiceBackend>> {
    GLOBAL
        .read()
        .unwrap_or_else(PoisonError::into_inner)
        .iter()
        .find(|b| b.provider() == name)
        .cloned()
}

pub fn deregister_backend(name: &str) -> bool {
    let mut g = GLOBAL.write().unwrap_or_else(PoisonError::into_inner);
    let before = g.len();
    g.retain(|b| b.provider() != name);
    before != g.len()
}

#[must_use]
pub fn providers() -> Vec<ServiceProvider> {
    backends().iter().map(|b| b.descriptor()).collect()
}

#[cfg(feature = "in-process")]
pub type InvokeThunk = Arc<
    dyn Fn(
            &str,
            String,
            Option<contract::invocation_scope::BackendCall>,
        ) -> Result<String, ServiceError>
        + Send
        + Sync
        + 'static,
>;

#[cfg(feature = "in-process")]
#[derive(Debug)]
pub struct ServiceSpec<'a> {
    pub name: String,
    pub owner: String,
    pub default_port: &'a str,
    pub runtimes_csv: &'a str,
    pub endpoint: String,
    pub capabilities: &'a [String],
    pub backup_spec: Option<contract::backup::BackupSpec>,
}

#[cfg(feature = "in-process")]
pub fn register_from_def(spec: ServiceSpec<'_>, invoke: InvokeThunk) -> Result<(), ServiceError> {
    if spec.owner.is_empty() || spec.owner != spec.name {
        return Err(ServiceError::Other(format!(
            "service backend `{}` must be registered by the plugin of the same id, not `{}`",
            spec.name, spec.owner
        )));
    }
    let default_port: u16 = spec.default_port.parse().map_err(|e| {
        ServiceError::Other(format!("bad default_port `{}`: {e}", spec.default_port))
    })?;
    let runtimes = spec
        .runtimes_csv
        .split(',')
        .filter(|s| !s.is_empty())
        .map(parse_runtime)
        .collect::<Result<Vec<_>, _>>()?;
    let capabilities = spec
        .capabilities
        .iter()
        .map(|c| ServiceCapability::parse(c))
        .collect::<Result<Vec<_>, _>>()?;
    register_backend(Arc::new(ServiceProxy {
        name: spec.name,
        owner: spec.owner,
        runtimes,
        default_port,
        endpoint: spec.endpoint,
        capabilities,
        backup_spec: spec.backup_spec,
        invoke,
    }));
    Ok(())
}

#[cfg(feature = "in-process")]
struct ServiceProxy {
    name: String,
    owner: String,
    runtimes: Vec<Runtime>,
    default_port: u16,
    endpoint: String,
    capabilities: Vec<ServiceCapability>,
    backup_spec: Option<contract::backup::BackupSpec>,
    invoke: InvokeThunk,
}

#[cfg(feature = "in-process")]
impl ServiceProxy {
    async fn call<A, R>(&self, op: &'static str, args: A) -> Result<R, ServiceError>
    where
        A: Serialize,
        R: serde::de::DeserializeOwned,
    {
        let args_json = serde_json::to_string(&args)
            .map_err(|e| ServiceError::Other(format!("encode `{op}` args: {e}")))?;
        let invoke = Arc::clone(&self.invoke);
        let call = utils::invocation_scope::capture("service", &self.name);
        let out = tokio::task::spawn_blocking(move || invoke(op, args_json, call))
            .await
            .map_err(|e| ServiceError::Transport(format!("`{op}` proxy task failed: {e}")))??;
        serde_json::from_str(&out)
            .map_err(|e| ServiceError::Other(format!("decode `{op}` result: {e}")))
    }

    fn fallback_spec(&self) -> Option<&contract::backup::BackupSpec> {
        self.backup_spec.as_ref().filter(|s| !s.include.is_empty())
    }
}

#[cfg(feature = "in-process")]
impl ServiceBackend for ServiceProxy {
    fn provider(&self) -> &str {
        &self.name
    }
    fn owner_plugin(&self) -> Option<&str> {
        Some(&self.owner)
    }
    fn runtimes(&self) -> Vec<Runtime> {
        self.runtimes.clone()
    }
    fn default_port(&self) -> u16 {
        self.default_port
    }
    fn capabilities(&self) -> Vec<ServiceCapability> {
        self.capabilities.clone()
    }
    fn endpoint(&self) -> String {
        self.endpoint.clone()
    }

    fn workload_spec<'a>(
        &'a self,
        runtime: Runtime,
        instance: &'a str,
        routes: &'a Routes,
    ) -> BoxFuture<'a, Result<WorkloadSpec, ServiceError>> {
        Box::pin(self.call(
            "workload_spec",
            RuntimeArgs {
                runtime,
                instance: instance.to_owned(),
                routes: routes.clone(),
            },
        ))
    }

    fn backup<'a>(
        &'a self,
        instance: &'a str,
        runtime: Option<Runtime>,
        method_name: Option<&'a str>,
    ) -> BoxFuture<'a, Result<BackupArtifact, ServiceError>> {
        Box::pin(async move {
            let result = self
                .call(
                    "backup",
                    BackupArgs {
                        instance: instance.to_owned(),
                        runtime,
                        method: method_name.map(str::to_owned),
                    },
                )
                .await;
            match (result, self.fallback_spec()) {
                (Err(e), Some(spec)) if e.is_unimplemented_for("backup") => {
                    generic_backup(
                        BackupFallbackCtx {
                            provider: &self.name,
                            data_paths: &[],
                            spec,
                            runtimes: &self.runtimes,
                        },
                        instance,
                        runtime,
                        method_name,
                    )
                    .await
                }
                (other, _) => other,
            }
        })
    }

    fn restore<'a>(
        &'a self,
        instance: &'a str,
        runtime: Option<Runtime>,
        method_name: Option<&'a str>,
        from: &'a BackupArtifact,
    ) -> BoxFuture<'a, Result<(), ServiceError>> {
        Box::pin(async move {
            let result = self
                .call(
                    "restore",
                    RestoreArgs {
                        instance: instance.to_owned(),
                        runtime,
                        method: method_name.map(str::to_owned),
                        from: from.clone(),
                    },
                )
                .await;
            match (result, self.fallback_spec()) {
                (Err(e), Some(spec)) if e.is_unimplemented_for("restore") => {
                    generic_restore(
                        BackupFallbackCtx {
                            provider: &self.name,
                            data_paths: &[],
                            spec,
                            runtimes: &self.runtimes,
                        },
                        instance,
                        runtime,
                        method_name,
                        from,
                    )
                    .await
                }
                (other, _) => other,
            }
        })
    }

    fn configure<'a>(
        &'a self,
        instance: &'a str,
        routes: &'a Routes,
        config: &'a str,
    ) -> BoxFuture<'a, Result<(), ServiceError>> {
        Box::pin(self.call(
            "configure",
            ConfigureArgs {
                instance: instance.to_owned(),
                routes: routes.clone(),
                config: config.to_owned(),
            },
        ))
    }

    fn status<'a>(
        &'a self,
        instance: &'a str,
        routes: &'a Routes,
    ) -> BoxFuture<'a, Result<ServiceStatus, ServiceError>> {
        Box::pin(self.call(
            "status",
            ReachArgs {
                instance: instance.to_owned(),
                routes: routes.clone(),
            },
        ))
    }
}

#[derive(Serialize, Deserialize)]
struct RuntimeArgs {
    runtime: Runtime,
    instance: String,
    routes: Routes,
}

#[derive(Serialize, Deserialize)]
struct ReachArgs {
    instance: String,
    routes: Routes,
}

#[derive(Serialize, Deserialize)]
struct BackupArgs {
    instance: String,
    runtime: Option<Runtime>,
    method: Option<String>,
}

#[derive(Serialize, Deserialize)]
struct RestoreArgs {
    instance: String,
    runtime: Option<Runtime>,
    method: Option<String>,
    from: BackupArtifact,
}

#[derive(Serialize, Deserialize)]
struct ConfigureArgs {
    instance: String,
    routes: Routes,
    config: String,
}

#[expect(
    clippy::disallowed_types,
    reason = "the plugin FFI invoke boundary carries raw JSON-RPC args and results"
)]
pub async fn dispatch_op(
    backend: &dyn ServiceBackend,
    op: &str,
    args: serde_json::Value,
) -> Result<serde_json::Value, serde_json::Value> {
    match op {
        "workload_spec" => {
            let a: RuntimeArgs = decode_args(op, args)?;
            encode_reply(
                &backend
                    .workload_spec(a.runtime, &a.instance, &a.routes)
                    .await
                    .map_err(op_failed)?,
            )
        }
        "backup" => {
            let a: BackupArgs = decode_args(op, args)?;
            encode_reply(
                &backend
                    .backup(&a.instance, a.runtime, a.method.as_deref())
                    .await
                    .map_err(op_failed)?,
            )
        }
        "restore" => {
            let a: RestoreArgs = decode_args(op, args)?;
            encode_reply(
                &backend
                    .restore(&a.instance, a.runtime, a.method.as_deref(), &a.from)
                    .await
                    .map_err(op_failed)?,
            )
        }
        "configure" => {
            let a: ConfigureArgs = decode_args(op, args)?;
            encode_reply(
                &backend
                    .configure(&a.instance, &a.routes, &a.config)
                    .await
                    .map_err(op_failed)?,
            )
        }
        "status" => {
            let a: ReachArgs = decode_args(op, args)?;
            encode_reply(
                &backend
                    .status(&a.instance, &a.routes)
                    .await
                    .map_err(op_failed)?,
            )
        }
        other => Err(serde_json::Value::String(format!(
            "backend has no operation '{other}'"
        ))),
    }
}

#[cfg(feature = "in-process")]
const IN_GUEST_TARBALL: &str = "/tmp/orca-backup.tar.gz";

#[cfg(feature = "in-process")]
#[derive(Debug)]
pub struct BackupContext<'a> {
    pub runtime: Runtime,
    pub instance: &'a str,
    pub provider: &'a str,
    pub data_paths: &'a [String],
    pub exclude: &'a [String],
    pub env: &'a BackupEnv,
}

#[cfg(feature = "in-process")]
const PBS_INHERITED: [&str; 3] = ["PBS_REPOSITORY", "PBS_PASSWORD", "PBS_FINGERPRINT"];

#[cfg(feature = "in-process")]
#[derive(Debug, Clone, Default)]
pub struct BackupEnv {
    pub path: Option<std::ffi::OsString>,
    pub pbs_repository: Option<String>,
    pub pbs_storage: Option<String>,
    pub pbs_client_image: Option<String>,
    pub pbs_inherited: Vec<&'static str>,
}

#[cfg(feature = "in-process")]
impl BackupEnv {
    #[must_use]
    pub fn from_process() -> Self {
        Self::from_lookup(utils::env::var_os)
    }

    #[must_use]
    pub fn from_lookup(var: impl Fn(&str) -> Option<std::ffi::OsString>) -> Self {
        let text = |key: &str| var(key).and_then(|v| v.into_string().ok());
        Self {
            path: var("PATH"),
            pbs_repository: text("PBS_REPOSITORY"),
            pbs_storage: text("ORCA_PBS_STORAGE"),
            pbs_client_image: text("ORCA_PBS_CLIENT_IMAGE"),
            pbs_inherited: PBS_INHERITED
                .into_iter()
                .filter(|key| var(key).is_some())
                .collect(),
        }
    }

    #[must_use]
    pub const fn pbs_available(&self) -> bool {
        self.pbs_repository.is_some() || self.pbs_storage.is_some()
    }

    fn has(&self, bin: &str) -> bool {
        utils::path::resolve_bin(bin, None, self.path.as_deref(), &[]).is_ok()
    }

    fn command(&self, program: &str, args: &[String]) -> Command {
        let mut c = Command::from(utils::command::new(program));
        if let Some(path) = &self.path {
            c.env("PATH", path);
        }
        c.args(args);
        c
    }

    async fn run(&self, program: &str, args: &[String]) -> Result<(), ServiceError> {
        let out = self
            .command(program, args)
            .output()
            .await
            .map_err(|e| ServiceError::Transport(format!("spawn `{program}`: {e}")))?;
        if !out.status.success() {
            let stderr = String::from_utf8_lossy(&out.stderr);
            return Err(ServiceError::Transport(format!(
                "`{program}` failed ({}): {}",
                out.status,
                stderr.trim()
            )));
        }
        Ok(())
    }
}

#[cfg(feature = "in-process")]
pub trait BackupMethod: Send + Sync {
    fn name(&self) -> &str;
    fn encrypts(&self) -> bool {
        false
    }
    fn supports(&self, _runtime: Runtime) -> bool {
        true
    }
    fn backup<'a>(
        &'a self,
        ctx: BackupContext<'a>,
    ) -> BoxFuture<'a, Result<BackupArtifact, ServiceError>>;
    fn restore<'a>(
        &'a self,
        ctx: BackupContext<'a>,
        from: &'a BackupArtifact,
    ) -> BoxFuture<'a, Result<(), ServiceError>>;
}

#[cfg(feature = "in-process")]
static METHODS: LazyLock<RwLock<Vec<Arc<dyn BackupMethod>>>> = LazyLock::new(|| {
    let methods: Vec<Arc<dyn BackupMethod>> = vec![Arc::new(TarMethod), Arc::new(PbsMethod)];
    RwLock::new(methods)
});

#[cfg(feature = "in-process")]
pub fn register_method(method: Arc<dyn BackupMethod>) {
    let mut g = METHODS.write().unwrap_or_else(PoisonError::into_inner);
    let name = method.name().to_owned();
    if let Some(slot) = g.iter_mut().find(|m| m.name() == name) {
        *slot = method;
    } else {
        g.push(method);
    }
}

#[cfg(feature = "in-process")]
pub fn backup_method(name: &str) -> Option<Arc<dyn BackupMethod>> {
    METHODS
        .read()
        .unwrap_or_else(PoisonError::into_inner)
        .iter()
        .find(|m| m.name() == name)
        .cloned()
}

#[cfg(feature = "in-process")]
pub fn methods() -> Vec<String> {
    METHODS
        .read()
        .unwrap_or_else(PoisonError::into_inner)
        .iter()
        .map(|m| m.name().to_owned())
        .collect()
}

#[cfg(feature = "in-process")]
#[must_use]
pub fn pbs_available() -> bool {
    BackupEnv::from_process().pbs_available()
}

#[cfg(feature = "in-process")]
pub fn select_method(
    method_name: Option<&str>,
    runtime: Runtime,
) -> Result<Arc<dyn BackupMethod>, ServiceError> {
    if let Some(name) = method_name
        && let Some(m) = backup_method(name)
    {
        return Ok(m);
    }
    let auto = if matches!(runtime, Runtime::Lxc | Runtime::Vm) && pbs_available() {
        "pbs"
    } else {
        "tar"
    };
    backup_method(auto)
        .or_else(|| backup_method("tar"))
        .ok_or_else(|| ServiceError::Other("no backup method is registered".to_owned()))
}

#[cfg(feature = "in-process")]
struct BackupFallbackCtx<'a> {
    provider: &'a str,
    data_paths: &'a [String],
    spec: &'a contract::backup::BackupSpec,
    runtimes: &'a [Runtime],
}

#[cfg(feature = "in-process")]
async fn generic_backup(
    ctx: BackupFallbackCtx<'_>,
    instance: &str,
    runtime: Option<Runtime>,
    method_name: Option<&str>,
) -> Result<BackupArtifact, ServiceError> {
    let paths = if ctx.spec.include.is_empty() {
        ctx.data_paths
    } else {
        &ctx.spec.include
    };
    let provider = ctx.provider;
    let rt = runtime
        .or_else(|| ctx.runtimes.first().copied())
        .ok_or_else(|| ServiceError::Other(format!("{provider}: no runtime to back up against")))?;
    let method = select_method(method_name, rt)?;
    refuse_unencrypted_secret(ctx.spec, method.as_ref())?;
    let env = BackupEnv::from_process();
    method
        .backup(BackupContext {
            runtime: rt,
            instance,
            provider,
            data_paths: paths,
            exclude: &ctx.spec.exclude,
            env: &env,
        })
        .await
}

#[cfg(feature = "in-process")]
fn refuse_unencrypted_secret(
    spec: &contract::backup::BackupSpec,
    method: &dyn BackupMethod,
) -> Result<(), ServiceError> {
    if spec.secret && !method.encrypts() {
        return Err(ServiceError::Other(format!(
            "refusing backup: the state holds secrets and method `{}` does not encrypt; \
             choose an encrypting method",
            method.name()
        )));
    }
    Ok(())
}

#[cfg(feature = "in-process")]
async fn generic_restore(
    ctx: BackupFallbackCtx<'_>,
    instance: &str,
    runtime: Option<Runtime>,
    method_name: Option<&str>,
    from: &BackupArtifact,
) -> Result<(), ServiceError> {
    let paths = if ctx.spec.include.is_empty() {
        ctx.data_paths
    } else {
        &ctx.spec.include
    };
    let provider = ctx.provider;
    let rt = runtime
        .or_else(|| ctx.runtimes.first().copied())
        .ok_or_else(|| ServiceError::Other(format!("{provider}: no runtime to restore against")))?;
    let method = select_method(method_name, rt)?;
    let env = BackupEnv::from_process();
    method
        .restore(
            BackupContext {
                runtime: rt,
                instance,
                provider,
                data_paths: paths,
                exclude: &ctx.spec.exclude,
                env: &env,
            },
            from,
        )
        .await
}

#[cfg(feature = "in-process")]
fn stamp() -> String {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or_else(|_| "0".to_owned(), |d| d.as_secs().to_string())
}

#[cfg(feature = "in-process")]
struct TarMethod;

#[cfg(feature = "in-process")]
impl TarMethod {
    const fn cli(runtime: Runtime) -> Option<&'static str> {
        match runtime {
            Runtime::Docker => Some("docker"),
            Runtime::Podman => Some("podman"),
            Runtime::Lxc => Some("pct"),
            Runtime::Vm => None,
        }
    }

    async fn stage(env: &BackupEnv, tarball: &str) -> Result<tempfile::TempDir, ServiceError> {
        if !env.has("tar") {
            return Err(ServiceError::Unsupported(
                "restore".to_owned(),
                "`tar` is not installed on this host. A quiesced container restore \
                 unpacks host-side, because the extract cannot run inside a stopped \
                 container."
                    .to_owned(),
            ));
        }
        let dir = tempfile::tempdir()
            .map_err(|e| ServiceError::Other(format!("staging dir for restore: {e}")))?;
        env.run(
            "tar",
            &[
                "xzf".to_owned(),
                tarball.to_owned(),
                "-C".to_owned(),
                dir.path().display().to_string(),
            ],
        )
        .await
        .map_err(|e| {
            ServiceError::Other(format!(
                "unpacking `{tarball}` into `{}` failed: {e}. If the host's temp \
                 filesystem is short of room for the uncompressed payload, point \
                 TMPDIR somewhere with space.",
                dir.path().display()
            ))
        })?;
        Ok(dir)
    }

    fn tar_cmd(paths: &[String], exclude: &[String]) -> String {
        let mut cmd = format!("tar czf {IN_GUEST_TARBALL}");
        for e in exclude.iter().map(|e| e.trim()).filter(|e| !e.is_empty()) {
            cmd.push_str(" --exclude=");
            cmd.push_str(&utils::shell::quote(e));
        }
        for p in paths.iter().map(|p| p.trim()).filter(|p| !p.is_empty()) {
            cmd.push(' ');
            cmd.push_str(&utils::shell::quote(p));
        }
        cmd
    }
}

#[cfg(feature = "in-process")]
impl BackupMethod for TarMethod {
    fn name(&self) -> &'static str {
        "tar"
    }
    fn supports(&self, runtime: Runtime) -> bool {
        Self::cli(runtime).is_some()
    }

    fn backup<'a>(
        &'a self,
        ctx: BackupContext<'a>,
    ) -> BoxFuture<'a, Result<BackupArtifact, ServiceError>> {
        Box::pin(async move {
            if ctx.data_paths.is_empty() {
                return Err(ServiceError::Other(format!(
                    "{}: no data_paths — override `backup` for a custom snapshot",
                    ctx.provider
                )));
            }
            let bin = Self::cli(ctx.runtime).ok_or_else(|| {
                ServiceError::Unsupported("backup".into(), format!("tar on {:?}", ctx.runtime))
            })?;
            let stamp = stamp();
            let out_dir = "/var/tmp/orca-backups";
            std::fs::create_dir_all(out_dir)
                .map_err(|e| ServiceError::Other(format!("mkdir {out_dir}: {e}")))?;
            let out_path = format!("{out_dir}/{}-{}-{stamp}.tar.gz", ctx.provider, ctx.instance);
            let handle = &ctx.instance;
            let tar_cmd = Self::tar_cmd(ctx.data_paths, ctx.exclude);

            if ctx.runtime == Runtime::Lxc {
                ctx.env
                    .run(
                        bin,
                        &[
                            "exec".into(),
                            handle.to_string(),
                            "--".into(),
                            "sh".into(),
                            "-c".into(),
                            tar_cmd,
                        ],
                    )
                    .await?;
                ctx.env
                    .run(
                        bin,
                        &[
                            "pull".into(),
                            handle.to_string(),
                            IN_GUEST_TARBALL.into(),
                            out_path.clone(),
                        ],
                    )
                    .await?;
            } else {
                ctx.env
                    .run(
                        bin,
                        &[
                            "exec".into(),
                            handle.to_string(),
                            "sh".into(),
                            "-c".into(),
                            tar_cmd,
                        ],
                    )
                    .await?;
                ctx.env
                    .run(
                        bin,
                        &[
                            "cp".into(),
                            format!("{handle}:{IN_GUEST_TARBALL}"),
                            out_path.clone(),
                        ],
                    )
                    .await?;
            }

            Ok(BackupArtifact {
                service: ctx.provider.to_owned(),
                instance: ctx.instance.to_owned(),
                path: out_path,
                timestamp: stamp,
                ..Default::default()
            })
        })
    }

    fn restore<'a>(
        &'a self,
        ctx: BackupContext<'a>,
        from: &'a BackupArtifact,
    ) -> BoxFuture<'a, Result<(), ServiceError>> {
        Box::pin(async move {
            let bin = Self::cli(ctx.runtime).ok_or_else(|| {
                ServiceError::Unsupported("restore".into(), format!("tar on {:?}", ctx.runtime))
            })?;
            let handle = &ctx.instance;
            if ctx.runtime == Runtime::Lxc {
                let extract = format!("tar xzf {IN_GUEST_TARBALL} -C /");
                ctx.env
                    .run(
                        bin,
                        &[
                            "push".into(),
                            handle.to_string(),
                            from.path.clone(),
                            IN_GUEST_TARBALL.into(),
                        ],
                    )
                    .await?;
                ctx.env
                    .run(
                        bin,
                        &[
                            "exec".into(),
                            handle.to_string(),
                            "--".into(),
                            "sh".into(),
                            "-c".into(),
                            extract,
                        ],
                    )
                    .await?;
                return Ok(());
            }

            let staging = Self::stage(ctx.env, &from.path).await?;
            quiesce(ctx.env, bin, handle).await?;
            let restored = ctx
                .env
                .run(
                    bin,
                    &[
                        "cp".into(),
                        format!("{}/.", staging.path().display()),
                        format!("{handle}:/"),
                    ],
                )
                .await;
            let restarted = unquiesce(ctx.env, bin, handle).await;
            settle(ctx.provider, handle, restored, restarted)
        })
    }
}

#[cfg(feature = "in-process")]
async fn quiesce(env: &BackupEnv, bin: &str, instance: &str) -> Result<(), ServiceError> {
    env.run(bin, &["stop".to_owned(), instance.to_owned()])
        .await
}

#[cfg(feature = "in-process")]
async fn unquiesce(env: &BackupEnv, bin: &str, instance: &str) -> Result<(), ServiceError> {
    env.run(bin, &["start".to_owned(), instance.to_owned()])
        .await
}

#[cfg(feature = "in-process")]
fn settle(
    what: &str,
    instance: &str,
    restored: Result<(), ServiceError>,
    restarted: Result<(), ServiceError>,
) -> Result<(), ServiceError> {
    match (restored, restarted) {
        (Ok(()), Ok(())) => Ok(()),
        (Ok(()), Err(e)) => Err(ServiceError::Other(format!(
            "{what}: data RESTORED, but `{instance}` did not start again: {e}. \
             The restore landed — start the service."
        ))),
        (Err(e), Ok(())) => Err(ServiceError::Other(format!(
            "{what}: restore FAILED ({e}); `{instance}` was restarted on its \
             previous data."
        ))),
        (Err(e), Err(r)) => Err(ServiceError::Other(format!(
            "{what}: restore FAILED ({e}) AND `{instance}` did not start again \
             ({r}). The service is DOWN and its data is in an unknown state."
        ))),
    }
}

#[cfg(feature = "in-process")]
struct PbsMethod;

#[cfg(feature = "in-process")]
impl PbsMethod {
    fn pbs_storage(env: &BackupEnv) -> String {
        env.pbs_storage.clone().unwrap_or_else(|| "pbs".to_owned())
    }

    fn backup_id(provider: &str, instance: &str) -> String {
        let raw = if instance.trim().is_empty() {
            provider.to_owned()
        } else {
            format!("{provider}-{instance}")
        };
        let cleaned: String = raw
            .trim()
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.') {
                    c
                } else {
                    '-'
                }
            })
            .collect();
        let mut out = String::with_capacity(cleaned.len());
        for c in cleaned.chars() {
            if c == '-' && out.ends_with('-') {
                continue;
            }
            out.push(c);
        }
        let out = out.trim_matches('-').to_owned();
        if out.is_empty() {
            "orca".to_owned()
        } else {
            out
        }
    }

    fn client_image(env: &BackupEnv) -> String {
        env.pbs_client_image
            .clone()
            .unwrap_or_else(|| "debian:bookworm-slim".to_owned())
    }

    fn container_runtime(env: &BackupEnv) -> Option<&'static str> {
        ["docker", "podman"].into_iter().find(|bin| env.has(bin))
    }

    fn containerize(
        env: &BackupEnv,
        image: &str,
        paths: &[String],
        client_args: &[String],
    ) -> Vec<String> {
        Self::containerize_with(env, image, paths, client_args, true)
    }

    fn containerize_writable(
        env: &BackupEnv,
        image: &str,
        paths: &[String],
        client_args: &[String],
    ) -> Vec<String> {
        Self::containerize_with(env, image, paths, client_args, false)
    }

    fn containerize_with(
        env: &BackupEnv,
        image: &str,
        paths: &[String],
        client_args: &[String],
        read_only: bool,
    ) -> Vec<String> {
        let mut args = vec!["run".to_owned(), "--rm".to_owned(), "-i".to_owned()];
        for p in paths.iter().map(|p| p.trim()).filter(|p| !p.is_empty()) {
            args.push("-v".to_owned());
            args.push(if read_only {
                format!("{p}:{p}:ro")
            } else {
                format!("{p}:{p}")
            });
        }
        for key in &env.pbs_inherited {
            args.push("-e".to_owned());
            args.push((*key).to_owned());
        }
        args.push(image.to_owned());
        args.push("proxmox-backup-client".to_owned());
        args.extend(client_args.iter().cloned());
        args
    }

    fn snapshot_from(artifact_path: &str, timestamp: &str) -> Option<String> {
        let group = artifact_path.strip_prefix("pbs:")?.trim();
        if group.is_empty() {
            return None;
        }
        if group.matches('/').count() >= 2 {
            return Some(group.to_owned());
        }
        let t = timestamp.trim();
        if t.is_empty() {
            return Some(format!("{group}/latest"));
        }
        Some(format!("{group}/{t}"))
    }

    async fn restore_paths(snapshot: &str, ctx: &BackupContext<'_>) -> Result<(), ServiceError> {
        for path in ctx.data_paths {
            let args = Self::restore_args(snapshot, path);
            if ctx.env.has("proxmox-backup-client") {
                ctx.env.run("proxmox-backup-client", &args).await?;
            } else {
                let bin = Self::container_runtime(ctx.env).ok_or_else(|| {
                    ServiceError::Unsupported(
                        "restore".to_owned(),
                        format!(
                            "{}: `proxmox-backup-client` is not installed and no \
                             container runtime is available to run it in.",
                            ctx.provider
                        ),
                    )
                })?;
                let image = Self::client_image(ctx.env);
                let wrapped =
                    Self::containerize_writable(ctx.env, &image, std::slice::from_ref(path), &args);
                ctx.env.run(bin, &wrapped).await?;
            }
        }
        Ok(())
    }

    fn restore_args(snapshot: &str, path: &str) -> Vec<String> {
        let archive = path.trim_matches('/').replace('/', "_");
        vec![
            "restore".to_owned(),
            snapshot.to_owned(),
            format!("{archive}.pxar"),
            path.to_owned(),
        ]
    }

    fn backup_args(
        provider: &str,
        instance: &str,
        paths: &[String],
        exclude: &[String],
    ) -> Vec<String> {
        let mut args = vec!["backup".to_owned()];
        for p in paths {
            let archive = p.trim_matches('/').replace('/', "_");
            args.push(format!("{archive}.pxar:{p}"));
        }
        for e in exclude.iter().map(|e| e.trim()).filter(|e| !e.is_empty()) {
            args.push("--exclude".to_owned());
            args.push(e.to_owned());
        }
        args.push("--backup-type".to_owned());
        args.push("host".to_owned());
        args.push("--backup-id".to_owned());
        args.push(Self::backup_id(provider, instance));
        args
    }

    fn vzdump_args(vmid: &str, storage: &str, exclude: &[String]) -> Vec<String> {
        let mut args = vec![
            vmid.to_owned(),
            "--storage".into(),
            storage.to_owned(),
            "--mode".into(),
            "snapshot".into(),
        ];
        for e in exclude.iter().map(|e| e.trim()).filter(|e| !e.is_empty()) {
            args.push("--exclude-path".to_owned());
            args.push(e.to_owned());
        }
        args
    }
}

#[cfg(feature = "in-process")]
impl PbsMethod {
    async fn backup_files(
        ctx: &BackupContext<'_>,
        stamp: String,
    ) -> Result<BackupArtifact, ServiceError> {
        if ctx.data_paths.is_empty() {
            return Err(ServiceError::Other(format!(
                "{}: no data_paths for pbs file backup",
                ctx.provider
            )));
        }
        let args = Self::backup_args(ctx.provider, ctx.instance, ctx.data_paths, ctx.exclude);
        if ctx.env.has("proxmox-backup-client") {
            ctx.env.run("proxmox-backup-client", &args).await?;
        } else {
            let bin = Self::container_runtime(ctx.env).ok_or_else(|| {
                ServiceError::Unsupported(
                    "backup".to_owned(),
                    format!(
                        "{}: `proxmox-backup-client` is not installed and no \
                         container runtime is available to run it in. The \
                         client is a glibc Debian package with no musl build, \
                         so on Alpine/Slackware hosts a container runtime is \
                         the only way to run it.",
                        ctx.provider
                    ),
                )
            })?;
            let image = Self::client_image(ctx.env);
            let wrapped = Self::containerize(ctx.env, &image, ctx.data_paths, &args);
            ctx.env.run(bin, &wrapped).await?;
        }
        Ok(BackupArtifact {
            service: ctx.provider.to_owned(),
            instance: ctx.instance.to_owned(),
            path: format!("pbs:host/{}", Self::backup_id(ctx.provider, ctx.instance)),
            timestamp: stamp,
            ..Default::default()
        })
    }
}

#[cfg(feature = "in-process")]
impl BackupMethod for PbsMethod {
    fn name(&self) -> &'static str {
        "pbs"
    }
    fn supports(&self, _runtime: Runtime) -> bool {
        pbs_available()
    }

    fn backup<'a>(
        &'a self,
        ctx: BackupContext<'a>,
    ) -> BoxFuture<'a, Result<BackupArtifact, ServiceError>> {
        Box::pin(async move {
            let stamp = stamp();
            match ctx.runtime {
                Runtime::Lxc | Runtime::Vm => {
                    let storage = Self::pbs_storage(ctx.env);
                    ctx.env
                        .run(
                            "vzdump",
                            &Self::vzdump_args(ctx.instance, &storage, ctx.exclude),
                        )
                        .await?;
                    Ok(BackupArtifact {
                        service: ctx.provider.to_owned(),
                        instance: ctx.instance.to_owned(),
                        path: format!("pbs:{storage}/{}", ctx.instance),
                        timestamp: stamp,
                        ..Default::default()
                    })
                }
                Runtime::Docker | Runtime::Podman => Self::backup_files(&ctx, stamp).await,
            }
        })
    }

    fn restore<'a>(
        &'a self,
        ctx: BackupContext<'a>,
        from: &'a BackupArtifact,
    ) -> BoxFuture<'a, Result<(), ServiceError>> {
        Box::pin(async move {
            match ctx.runtime {
                Runtime::Lxc | Runtime::Vm => Err(ServiceError::Unsupported(
                    "restore".to_owned(),
                    format!(
                        "{}: a whole-guest PBS restore destroys and recreates the guest, \
                         and the target vmid is not implied by anything here. Run it \
                         deliberately: `pct restore <vmid> <volume>` (LXC) or \
                         `qmrestore <volume> <vmid>` (VM). Per-unit file restore is \
                         supported for container runtimes.",
                        ctx.provider
                    ),
                )),
                Runtime::Docker | Runtime::Podman => {
                    if ctx.data_paths.is_empty() {
                        return Err(ServiceError::Other(format!(
                            "{}: no data_paths to restore into",
                            ctx.provider
                        )));
                    }
                    let snapshot =
                        Self::snapshot_from(&from.path, &from.timestamp).ok_or_else(|| {
                            ServiceError::Other(format!(
                                "{}: `{}` is not a PBS artifact — this method restores only \
                                 snapshots it wrote (`pbs:<type>/<id>`)",
                                ctx.provider, from.path
                            ))
                        })?;
                    let bin = TarMethod::cli(ctx.runtime).ok_or_else(|| {
                        ServiceError::Unsupported(
                            "restore".to_owned(),
                            format!("no container CLI for {:?}", ctx.runtime),
                        )
                    })?;

                    quiesce(ctx.env, bin, ctx.instance).await?;
                    let restored = Self::restore_paths(&snapshot, &ctx).await;
                    let restarted = unquiesce(ctx.env, bin, ctx.instance).await;
                    settle(ctx.provider, ctx.instance, restored, restarted)
                }
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fake {
        name: String,
    }

    impl ServiceBackend for Fake {
        fn provider(&self) -> &str {
            &self.name
        }
        fn runtimes(&self) -> Vec<Runtime> {
            vec![Runtime::Docker, Runtime::Lxc]
        }
        fn default_port(&self) -> u16 {
            8080
        }
        fn status<'a>(
            &'a self,
            _instance: &'a str,
            _routes: &'a Routes,
        ) -> BoxFuture<'a, Result<ServiceStatus, ServiceError>> {
            Box::pin(async move {
                Ok(ServiceStatus {
                    healthy: true,
                    detail: "ok".into(),
                    ..Default::default()
                })
            })
        }
    }

    #[test]
    fn backup_spec_defaults_to_paths_over_data_paths() {
        use contract::backup::BackupStrategy;
        struct WithData;
        impl ServiceBackend for WithData {
            fn provider(&self) -> &'static str {
                "withdata"
            }
            fn runtimes(&self) -> Vec<Runtime> {
                vec![Runtime::Docker]
            }
            fn default_port(&self) -> u16 {
                80
            }
            fn data_paths(&self) -> Vec<String> {
                vec!["/config".into(), "/data".into()]
            }
        }
        let bare = Fake { name: "f".into() };
        let s = bare.backup_spec();
        assert!(s.include.is_empty());
        assert_eq!(s.strategies, vec![BackupStrategy::Paths]);

        let s = WithData.backup_spec();
        assert_eq!(s.include, vec!["/config".to_owned(), "/data".to_owned()]);
        assert_eq!(s.strategies, vec![BackupStrategy::Paths]);
    }

    #[cfg(feature = "in-process")]
    #[tokio::test]
    async fn dispatch_routes_status_and_unimplemented() {
        let f = Fake {
            name: "fake".into(),
        };
        let out = dispatch_op(
            &f,
            "status",
            serde_json::json!({"instance":"x","routes":[]}),
        )
        .await
        .expect("status ok");
        assert_eq!(out["healthy"], serde_json::json!(true));

        let err = dispatch_op(
            &f,
            "workload_spec",
            serde_json::json!({"runtime":"docker","instance":"x","routes":[]}),
        )
        .await
        .expect_err("workload_spec unimplemented");
        let err = err.to_string();
        assert!(err.contains("not yet implemented"), "got: {err}");

        let err = dispatch_op(&f, "frobnicate", serde_json::json!({}))
            .await
            .expect_err("unknown op")
            .to_string();
        assert!(err.contains("no operation"), "got: {err}");
    }

    #[test]
    fn registry_replaces_by_name() {
        register_backend(Arc::new(Fake { name: "dup".into() }));
        register_backend(Arc::new(Fake { name: "dup".into() }));
        assert_eq!(
            backends().iter().filter(|b| b.provider() == "dup").count(),
            1
        );
        assert!(deregister_backend("dup"));
    }

    #[test]
    fn runtime_roundtrips_via_deploy_target_mapping() {
        for r in [Runtime::Docker, Runtime::Podman, Runtime::Lxc, Runtime::Vm] {
            assert_eq!(parse_runtime(&runtime_str(r)).unwrap(), r);
        }
    }

    #[test]
    fn parse_runtime_rejects_unknown() {
        let e = parse_runtime("banana").expect_err("unknown runtime");
        assert!(e.to_string().contains("unknown runtime `banana`"), "{e}");
    }

    #[test]
    fn service_capability_as_str_and_parse_round_trip() {
        for c in [
            ServiceCapability::Deploy,
            ServiceCapability::Backup,
            ServiceCapability::Restore,
            ServiceCapability::Configure,
            ServiceCapability::Status,
        ] {
            assert_eq!(ServiceCapability::parse(c.as_str()).unwrap(), c);
        }
    }

    #[test]
    fn service_capability_parse_rejects_unknown() {
        let e = ServiceCapability::parse("frobnicate").expect_err("unknown cap");
        assert!(
            e.to_string()
                .contains("unknown service capability `frobnicate`"),
            "{e}"
        );
    }

    #[test]
    fn service_error_unimplemented_message() {
        let e = ServiceError::unimplemented("deploy");
        assert_eq!(e.to_string(), "`deploy` not yet implemented");
    }

    #[cfg(feature = "in-process")]
    #[test]
    fn unimplemented_matcher_accepts_bare_and_provider_prefixed_ops() {
        assert!(ServiceError::unimplemented("backup").is_unimplemented_for("backup"));
        assert!(ServiceError::unimplemented("kavita.backup").is_unimplemented_for("backup"));
        assert!(!ServiceError::unimplemented("kavita.backup").is_unimplemented_for("restore"));
        assert!(
            !ServiceError::Other("`rollback` not yet implemented".into())
                .is_unimplemented_for("backup")
        );
    }

    #[test]
    fn service_error_display_variants() {
        assert_eq!(
            ServiceError::Transport("boom".into()).to_string(),
            "transport error: boom"
        );
        assert_eq!(
            ServiceError::Unsupported("backup".into(), "abs".into()).to_string(),
            "operation `backup` not supported by service backend `abs`"
        );
        assert_eq!(
            ServiceError::NotFound("abs".into()).to_string(),
            "service not found: abs"
        );
        assert_eq!(ServiceError::Other("x".into()).to_string(), "x");
    }

    #[test]
    fn default_capabilities_is_full_set() {
        let f = Fake { name: "f".into() };
        assert_eq!(
            f.capabilities(),
            vec![
                ServiceCapability::Deploy,
                ServiceCapability::Backup,
                ServiceCapability::Restore,
                ServiceCapability::Configure,
                ServiceCapability::Status,
            ]
        );
        assert_eq!(f.endpoint(), "");
        assert!(f.data_paths().is_empty());
    }

    #[test]
    fn descriptor_composes_backend_self_report() {
        let f = Fake { name: "abs".into() };
        let d = f.descriptor();
        assert_eq!(d.name, "abs");
        assert_eq!(d.runtimes, vec![Runtime::Docker, Runtime::Lxc]);
        assert_eq!(d.default_port, 8080);
        assert_eq!(d.endpoint, "");
        assert_eq!(d.capabilities.len(), 5);
    }

    #[test]
    fn routes_carry_the_address_and_the_two_reads_derived_from_it() {
        let routes = Routes::from(vec![Route::new("lan_v4", "http", "h", Some(4533))]);
        let s = serde_json::to_string(&routes).unwrap();
        let back: Routes = serde_json::from_str(&s).unwrap();

        assert_eq!(back.primary_url(), "http://h:4533");
        assert_eq!(back.publish_port(0), 4533);

        let none = Routes::new();
        assert_eq!(none.primary_url(), "");
        assert_eq!(none.publish_port(8080), 8080);

        let reach_only = Routes::from(vec![Route::new("fqdn", "https", "x.example", Some(443))]);
        assert_eq!(reach_only.publish_port(8080), 8080);
        assert_eq!(reach_only.primary_url(), "https://x.example:443");
    }

    #[test]
    fn service_status_default_and_info_none_tag() {
        let st = ServiceStatus::default();
        assert!(!st.healthy);
        assert_eq!(st.detail, "");
        let v = serde_json::to_value(st.info).unwrap();
        assert_eq!(v, serde_json::json!({"kind":"none"}));
        assert!(matches!(ServiceInfo::default(), ServiceInfo::None));
    }

    #[test]
    fn backup_artifact_defaults_size_and_checksum() {
        let a: BackupArtifact = serde_json::from_value(serde_json::json!({
            "service":"abs","instance":"main","path":"/p","timestamp":"20250101-000000"
        }))
        .expect("artifact decodes");
        assert_eq!(a.size_bytes, 0);
        assert_eq!(a.checksum, "");
    }

    #[test]
    fn backend_lookup_and_providers_reflect_registry() {
        register_backend(Arc::new(Fake {
            name: "reg-look".into(),
        }));
        let b = backend("reg-look").expect("found");
        assert_eq!(b.provider(), "reg-look");
        assert!(backend("does-not-exist").is_none());
        assert!(providers().iter().any(|p| p.name == "reg-look"));
        assert!(deregister_backend("reg-look"));
        assert!(!deregister_backend("reg-look"));
    }

    struct FullBackend;
    impl ServiceBackend for FullBackend {
        fn provider(&self) -> &'static str {
            "full"
        }
        fn runtimes(&self) -> Vec<Runtime> {
            vec![Runtime::Docker]
        }
        fn default_port(&self) -> u16 {
            9000
        }
        fn workload_spec<'a>(
            &'a self,
            runtime: Runtime,
            instance: &'a str,
            _routes: &'a Routes,
        ) -> BoxFuture<'a, Result<WorkloadSpec, ServiceError>> {
            let name = format!("{}-{}", instance, runtime_str(runtime));
            Box::pin(async move { Ok(WorkloadSpec::new(name)) })
        }
        fn configure<'a>(
            &'a self,
            _instance: &'a str,
            _routes: &'a Routes,
            config: &'a str,
        ) -> BoxFuture<'a, Result<(), ServiceError>> {
            Box::pin(async move {
                if config.is_empty() {
                    Err(ServiceError::Other("empty config".into()))
                } else {
                    Ok(())
                }
            })
        }
    }

    #[cfg(feature = "in-process")]
    #[tokio::test]
    async fn dispatch_routes_workload_spec_success() {
        let b = FullBackend;
        let out = dispatch_op(
            &b,
            "workload_spec",
            serde_json::json!({"runtime":"docker","instance":"x","routes":[]}),
        )
        .await
        .expect("workload_spec ok");
        assert_eq!(out["name"], serde_json::json!("x-docker"));
    }

    #[cfg(feature = "in-process")]
    #[tokio::test]
    async fn dispatch_routes_configure_and_surfaces_backend_error() {
        let b = FullBackend;
        dispatch_op(
            &b,
            "configure",
            serde_json::json!({"instance":"x","routes":[],"config":"yaml"}),
        )
        .await
        .expect("configure ok");

        let e = dispatch_op(
            &b,
            "configure",
            serde_json::json!({"instance":"x","routes":[],"config":""}),
        )
        .await
        .expect_err("empty config errors")
        .to_string();
        assert!(e.contains("empty config"), "{e}");
    }

    #[cfg(feature = "in-process")]
    #[tokio::test]
    async fn dispatch_backup_and_restore_default_to_unimplemented() {
        let f = Fake {
            name: "fake".into(),
        };
        let e = dispatch_op(&f, "backup", serde_json::json!({"instance":"x"}))
            .await
            .expect_err("backup needs runtime or unimpl");
        assert!(!e.to_string().is_empty());

        let e = dispatch_op(
            &f,
            "restore",
            serde_json::json!({"instance":"x","from":{"service":"s","instance":"i","path":"/p","timestamp":"t"}}),
        )
        .await
        .expect_err("restore errors without a real instance");
        assert!(!e.to_string().is_empty());
    }

    #[cfg(feature = "in-process")]
    #[tokio::test]
    async fn dispatch_reports_decode_error_on_malformed_args() {
        let f = Fake {
            name: "fake".into(),
        };
        let e = dispatch_op(&f, "status", serde_json::json!("not an object"))
            .await
            .expect_err("bad args")
            .to_string();
        assert!(e.contains("decode status args"), "{e}");
    }

    #[cfg(feature = "in-process")]
    #[tokio::test]
    async fn register_from_def_wires_proxy_ops_and_deregisters() {
        let thunk: InvokeThunk = Arc::new(|op: &str, args_json: String, _call| match op {
            "status" => {
                let _a: ReachArgs = serde_json::from_str(&args_json).unwrap();
                let st = ServiceStatus {
                    healthy: true,
                    detail: "proxied".into(),
                    ..Default::default()
                };
                Ok(serde_json::to_string(&st).unwrap())
            }
            "configure" => {
                let a: ConfigureArgs = serde_json::from_str(&args_json).unwrap();
                assert_eq!(a.config, "cfg");
                Ok("null".to_owned())
            }
            other => Err(ServiceError::Other(format!("unexpected {other}"))),
        });

        register_from_def(
            ServiceSpec {
                name: "proxy-abs".into(),
                owner: "proxy-abs".into(),
                default_port: "8080",
                runtimes_csv: "docker,lxc",
                endpoint: "http://abs".into(),
                capabilities: &["status".into(), "configure".into()],
                backup_spec: None,
            },
            thunk,
        )
        .expect("def registers");

        let b = backend("proxy-abs").expect("registered");
        assert_eq!(b.default_port(), 8080);
        assert_eq!(b.runtimes(), vec![Runtime::Docker, Runtime::Lxc]);
        assert_eq!(b.endpoint(), "http://abs");
        assert_eq!(
            b.capabilities(),
            vec![ServiceCapability::Status, ServiceCapability::Configure]
        );

        let routes = Routes::from(vec![Route::new("lan_v4", "http", "abs", None)]);
        let st = b.status("main", &routes).await.expect("proxied status");
        assert!(st.healthy);
        assert_eq!(st.detail, "proxied");
        b.configure("main", &routes, "cfg")
            .await
            .expect("proxied configure");

        assert!(deregister_backend("proxy-abs"));
        assert!(backend("proxy-abs").is_none());
    }

    #[cfg(feature = "in-process")]
    #[test]
    fn register_from_def_rejects_bad_port_runtime_and_capability() {
        let thunk: InvokeThunk = Arc::new(|_, _, _call| Ok("null".into()));
        assert!(
            register_from_def(
                ServiceSpec {
                    name: "bad-port".into(),
                    owner: "bad-port".into(),
                    default_port: "not-a-number",
                    runtimes_csv: "docker",
                    endpoint: "e".into(),
                    capabilities: &[],
                    backup_spec: None
                },
                Arc::clone(&thunk)
            )
            .is_err()
        );
        assert!(
            register_from_def(
                ServiceSpec {
                    name: "bad-rt".into(),
                    owner: "bad-rt".into(),
                    default_port: "80",
                    runtimes_csv: "docker,banana",
                    endpoint: "e".into(),
                    capabilities: &[],
                    backup_spec: None
                },
                Arc::clone(&thunk)
            )
            .is_err()
        );
        assert!(
            register_from_def(
                ServiceSpec {
                    name: "bad-cap".into(),
                    owner: "bad-cap".into(),
                    default_port: "80",
                    runtimes_csv: "docker",
                    endpoint: "e".into(),
                    capabilities: &["fly".into()],
                    backup_spec: None
                },
                thunk
            )
            .is_err()
        );
    }

    #[cfg(feature = "in-process")]
    #[test]
    fn a_service_registered_under_another_plugins_id_is_refused() {
        let thunk: InvokeThunk = Arc::new(|_, _, _call| Ok("null".into()));
        let err = register_from_def(
            ServiceSpec {
                name: "victim-svc".into(),
                owner: "attacker".into(),
                default_port: "80",
                runtimes_csv: "docker",
                endpoint: "e".into(),
                capabilities: &[],
                backup_spec: None,
            },
            Arc::clone(&thunk),
        )
        .expect_err("owner mismatch refused");
        assert!(err.to_string().contains("attacker"), "{err}");
        assert!(backend("victim-svc").is_none());

        register_from_def(
            ServiceSpec {
                name: "owned-svc".into(),
                owner: "owned-svc".into(),
                default_port: "80",
                runtimes_csv: "docker",
                endpoint: "e".into(),
                capabilities: &[],
                backup_spec: None,
            },
            thunk,
        )
        .expect("matching owner registers");
        let b = backend("owned-svc").expect("registered");
        assert_eq!(b.owner_plugin(), Some("owned-svc"));
        deregister_backend("owned-svc");
    }

    #[cfg(feature = "in-process")]
    #[test]
    fn register_from_def_ignores_empty_runtime_csv_entries() {
        let thunk: InvokeThunk = Arc::new(|_, _, _call| Ok("null".into()));
        register_from_def(
            ServiceSpec {
                name: "empty-csv".into(),
                owner: "empty-csv".into(),
                default_port: "80",
                runtimes_csv: "docker,,",
                endpoint: "e".into(),
                capabilities: &[],
                backup_spec: None,
            },
            thunk,
        )
        .expect("empty csv segments filtered");
        let b = backend("empty-csv").expect("registered");
        assert_eq!(b.runtimes(), vec![Runtime::Docker]);
        deregister_backend("empty-csv");
    }

    #[cfg(feature = "in-process")]
    #[test]
    fn builtin_backup_methods_present() {
        let names = methods();
        assert!(names.iter().any(|n| n == "tar"), "{names:?}");
        assert!(names.iter().any(|n| n == "pbs"), "{names:?}");
        assert!(backup_method("tar").is_some());
        assert!(backup_method("pbs").is_some());
        assert!(backup_method("nonexistent").is_none());
    }

    #[cfg(feature = "in-process")]
    #[test]
    fn tar_method_cli_mapping_and_supports() {
        assert_eq!(TarMethod::cli(Runtime::Docker), Some("docker"));
        assert_eq!(TarMethod::cli(Runtime::Podman), Some("podman"));
        assert_eq!(TarMethod::cli(Runtime::Lxc), Some("pct"));
        assert_eq!(TarMethod::cli(Runtime::Vm), None);
        let tar = TarMethod;
        assert!(tar.supports(Runtime::Docker));
        assert!(!tar.supports(Runtime::Vm));
        assert_eq!(tar.name(), "tar");
    }

    #[cfg(feature = "in-process")]
    #[test]
    fn pbs_method_name_supports_and_storage() {
        let pbs = PbsMethod;
        assert_eq!(pbs.name(), "pbs");
        assert_eq!(pbs.supports(Runtime::Lxc), pbs_available());
        assert_eq!(PbsMethod::pbs_storage(&BackupEnv::default()), "pbs");
    }

    #[cfg(feature = "in-process")]
    #[tokio::test]
    async fn tar_backup_rejects_empty_data_paths_and_bare_vm() {
        let env = BackupEnv::default();
        let tar = TarMethod;
        let instance = "inst";
        let e = tar
            .backup(BackupContext {
                runtime: Runtime::Docker,
                instance,
                provider: "abs",
                data_paths: &[],
                exclude: &[],
                env: &env,
            })
            .await
            .expect_err("no data_paths");
        assert!(e.to_string().contains("no data_paths"), "{e}");

        let paths = ["/config".to_owned()];
        let e = tar
            .backup(BackupContext {
                runtime: Runtime::Vm,
                instance,
                provider: "abs",
                data_paths: &paths,
                exclude: &[],
                env: &env,
            })
            .await
            .expect_err("no tar path on bare vm");
        assert!(matches!(e, ServiceError::Unsupported(_, _)), "{e}");
    }

    #[cfg(feature = "in-process")]
    #[tokio::test]
    async fn tar_restore_on_bare_vm_is_unsupported() {
        let env = BackupEnv::default();
        let tar = TarMethod;
        let instance = "inst";
        let art = BackupArtifact::default();
        let e = tar
            .restore(
                BackupContext {
                    runtime: Runtime::Vm,
                    instance,
                    provider: "abs",
                    data_paths: &[],
                    exclude: &[],
                    env: &env,
                },
                &art,
            )
            .await
            .expect_err("no tar restore on bare vm");
        assert!(matches!(e, ServiceError::Unsupported(_, _)), "{e}");
    }

    #[cfg(feature = "in-process")]
    #[test]
    fn select_method_honors_explicit_choice() {
        struct Restic;
        impl BackupMethod for Restic {
            fn name(&self) -> &'static str {
                "restic-test"
            }
            fn backup<'a>(
                &'a self,
                _ctx: BackupContext<'a>,
            ) -> BoxFuture<'a, Result<BackupArtifact, ServiceError>> {
                Box::pin(async move { Ok(BackupArtifact::default()) })
            }
            fn restore<'a>(
                &'a self,
                _ctx: BackupContext<'a>,
                _from: &'a BackupArtifact,
            ) -> BoxFuture<'a, Result<(), ServiceError>> {
                Box::pin(async move { Ok(()) })
            }
        }
        register_method(Arc::new(Restic));
        let method = Some("restic-test");
        assert_eq!(
            select_method(method, Runtime::Docker).unwrap().name(),
            "restic-test"
        );
    }

    #[cfg(feature = "in-process")]
    #[test]
    fn select_method_defaults_to_tar_for_containers() {
        assert_eq!(select_method(None, Runtime::Docker).unwrap().name(), "tar");
        assert_eq!(select_method(None, Runtime::Podman).unwrap().name(), "tar");
    }

    #[cfg(feature = "in-process")]
    #[test]
    fn select_method_falls_back_to_tar_when_choice_unregistered() {
        let method = Some("ghost");
        assert_eq!(
            select_method(method, Runtime::Docker).unwrap().name(),
            "tar"
        );
    }

    #[cfg(feature = "in-process")]
    #[test]
    fn register_method_replaces_by_name() {
        struct One;
        impl BackupMethod for One {
            fn name(&self) -> &'static str {
                "dup-method"
            }
            fn backup<'a>(
                &'a self,
                _ctx: BackupContext<'a>,
            ) -> BoxFuture<'a, Result<BackupArtifact, ServiceError>> {
                Box::pin(async move { Ok(BackupArtifact::default()) })
            }
            fn restore<'a>(
                &'a self,
                _ctx: BackupContext<'a>,
                _from: &'a BackupArtifact,
            ) -> BoxFuture<'a, Result<(), ServiceError>> {
                Box::pin(async move { Ok(()) })
            }
        }
        register_method(Arc::new(One));
        register_method(Arc::new(One));
        assert_eq!(methods().iter().filter(|n| *n == "dup-method").count(), 1);
    }

    #[cfg(feature = "in-process")]
    #[tokio::test]
    async fn proxy_workload_spec_backup_and_restore_round_trip() {
        let thunk: InvokeThunk = Arc::new(|op: &str, args_json: String, _call| match op {
            "workload_spec" => {
                let a: RuntimeArgs = serde_json::from_str(&args_json).unwrap();
                let spec = WorkloadSpec::new(format!("{}-{}", a.instance, runtime_str(a.runtime)));
                Ok(serde_json::to_string(&spec).unwrap())
            }
            "backup" => {
                let a: BackupArgs = serde_json::from_str(&args_json).unwrap();
                let art = BackupArtifact {
                    service: "proxied".into(),
                    instance: a.instance,
                    path: "/backups/x.tar.gz".into(),
                    timestamp: "20250101-000000".into(),
                    ..Default::default()
                };
                Ok(serde_json::to_string(&art).unwrap())
            }
            "restore" => {
                let a: RestoreArgs = serde_json::from_str(&args_json).unwrap();
                assert_eq!(a.from.path, "/backups/x.tar.gz");
                Ok("null".to_owned())
            }
            other => Err(ServiceError::Other(format!("unexpected {other}"))),
        });

        register_from_def(
            ServiceSpec {
                name: "proxy-full".into(),
                owner: "proxy-full".into(),
                default_port: "8080",
                runtimes_csv: "docker",
                endpoint: "http://x".into(),
                capabilities: &["deploy".into(), "backup".into(), "restore".into()],
                backup_spec: None,
            },
            thunk,
        )
        .expect("def registers");

        let b = backend("proxy-full").expect("registered");
        let instance = "main";
        let spec = b
            .workload_spec(Runtime::Docker, instance, &Routes::new())
            .await
            .expect("proxied workload_spec");
        assert_eq!(spec.name, "main-docker");

        let art = b
            .backup(instance, None, None)
            .await
            .expect("proxied backup");
        assert_eq!(art.service, "proxied");
        assert_eq!(art.instance, "main");
        assert_eq!(art.path, "/backups/x.tar.gz");

        let from = BackupArtifact {
            path: "/backups/x.tar.gz".into(),
            ..Default::default()
        };
        b.restore(instance, None, None, &from)
            .await
            .expect("proxied restore");

        assert!(deregister_backend("proxy-full"));
    }

    #[cfg(feature = "in-process")]
    #[tokio::test]
    async fn proxy_reports_decode_error_on_bad_thunk_output() {
        let thunk: InvokeThunk = Arc::new(|_, _, _call| Ok("not json".to_owned()));
        register_from_def(
            ServiceSpec {
                name: "proxy-baddec".into(),
                owner: "proxy-baddec".into(),
                default_port: "80",
                runtimes_csv: "docker",
                endpoint: String::new(),
                capabilities: &["status".into()],
                backup_spec: None,
            },
            thunk,
        )
        .expect("def registers");
        let b = backend("proxy-baddec").expect("registered");
        let e = b
            .status("main", &Routes::new())
            .await
            .expect_err("bad thunk output");
        assert!(e.to_string().contains("decode `status` result"), "{e}");
        deregister_backend("proxy-baddec");
    }

    #[cfg(feature = "in-process")]
    #[tokio::test]
    async fn proxy_propagates_thunk_error() {
        let thunk: InvokeThunk =
            Arc::new(|_, _, _call| Err(ServiceError::Transport("upstream boom".into())));
        register_from_def(
            ServiceSpec {
                name: "proxy-err".into(),
                owner: "proxy-err".into(),
                default_port: "80",
                runtimes_csv: "docker",
                endpoint: String::new(),
                capabilities: &["status".into()],
                backup_spec: None,
            },
            thunk,
        )
        .expect("def registers");
        let b = backend("proxy-err").expect("registered");
        let e = b
            .status("main", &Routes::new())
            .await
            .expect_err("thunk error");
        assert!(e.to_string().contains("upstream boom"), "{e}");
        deregister_backend("proxy-err");
    }

    struct StubMethod;
    impl BackupMethod for StubMethod {
        fn name(&self) -> &'static str {
            "stub-fallback"
        }
        fn backup<'a>(
            &'a self,
            ctx: BackupContext<'a>,
        ) -> BoxFuture<'a, Result<BackupArtifact, ServiceError>> {
            let instance = ctx.instance.to_owned();
            let data_paths = ctx.data_paths.to_vec();
            Box::pin(async move {
                Ok(BackupArtifact {
                    service: "fallback".into(),
                    instance,
                    path: format!("/backups/{}.tar.gz", data_paths.join(",")),
                    timestamp: "20260101-000000".into(),
                    ..Default::default()
                })
            })
        }
        fn restore<'a>(
            &'a self,
            _ctx: BackupContext<'a>,
            _from: &'a BackupArtifact,
        ) -> BoxFuture<'a, Result<(), ServiceError>> {
            Box::pin(async move { Ok(()) })
        }
    }

    #[cfg(feature = "in-process")]
    #[tokio::test]
    async fn proxy_backup_falls_back_to_generic_tar_when_plugin_unimplemented() {
        register_method(Arc::new(StubMethod));
        let thunk: InvokeThunk = Arc::new(|op: &str, _args_json: String, _call| {
            Err(unimplemented_default("proxy-fallback", op))
        });

        register_from_def(
            ServiceSpec {
                name: "proxy-fallback".into(),
                owner: "proxy-fallback".into(),
                default_port: "80",
                runtimes_csv: "docker",
                endpoint: "http://x".into(),
                capabilities: &["backup".into()],
                backup_spec: Some(contract::backup::BackupSpec::paths(["/config".to_owned()])),
            },
            thunk,
        )
        .expect("def registers");

        let b = backend("proxy-fallback").expect("registered");
        let art = b
            .backup("main", Some(Runtime::Docker), Some("stub-fallback"))
            .await
            .expect("falls back to the generic backup path");
        assert_eq!(art.service, "fallback");
        assert!(art.path.contains("/config"), "{}", art.path);

        deregister_backend("proxy-fallback");
    }

    #[cfg(feature = "in-process")]
    #[tokio::test]
    async fn proxy_restore_falls_back_to_generic_tar_when_plugin_unimplemented() {
        register_method(Arc::new(StubMethod));
        let thunk: InvokeThunk =
            Arc::new(|op: &str, _args_json: String, _call| Err(ServiceError::unimplemented(op)));

        register_from_def(
            ServiceSpec {
                name: "proxy-restore-fallback".into(),
                owner: "proxy-restore-fallback".into(),
                default_port: "80",
                runtimes_csv: "docker",
                endpoint: "http://x".into(),
                capabilities: &["restore".into()],
                backup_spec: Some(contract::backup::BackupSpec::paths(["/config".to_owned()])),
            },
            thunk,
        )
        .expect("def registers");

        let b = backend("proxy-restore-fallback").expect("registered");
        let from = BackupArtifact {
            path: "/backups/config.tar.gz".into(),
            ..Default::default()
        };
        b.restore("main", Some(Runtime::Docker), Some("stub-fallback"), &from)
            .await
            .expect("falls back to the generic restore path");

        deregister_backend("proxy-restore-fallback");
    }

    #[cfg(feature = "in-process")]
    #[tokio::test]
    async fn proxy_backup_prefers_plugin_implementation_over_fallback() {
        let thunk: InvokeThunk = Arc::new(|op: &str, args_json: String, _call| match op {
            "backup" => {
                let a: BackupArgs = serde_json::from_str(&args_json).unwrap();
                let art = BackupArtifact {
                    service: "plugin-native".into(),
                    instance: a.instance,
                    path: "/db/dump.sql".into(),
                    timestamp: "20260101-000000".into(),
                    ..Default::default()
                };
                Ok(serde_json::to_string(&art).unwrap())
            }
            other => Err(ServiceError::Other(format!("unexpected {other}"))),
        });

        register_from_def(
            ServiceSpec {
                name: "proxy-native-backup".into(),
                owner: "proxy-native-backup".into(),
                default_port: "80",
                runtimes_csv: "docker",
                endpoint: "http://x".into(),
                capabilities: &["backup".into()],
                backup_spec: Some(contract::backup::BackupSpec::paths(["/config".to_owned()])),
            },
            thunk,
        )
        .expect("def registers");

        let b = backend("proxy-native-backup").expect("registered");
        let art = b
            .backup("main", None, None)
            .await
            .expect("plugin's own backup wins");
        assert_eq!(art.service, "plugin-native");
        assert_eq!(art.path, "/db/dump.sql");

        deregister_backend("proxy-native-backup");
    }

    #[cfg(feature = "in-process")]
    #[tokio::test]
    async fn proxy_backup_propagates_real_errors_without_falling_back() {
        let thunk: InvokeThunk =
            Arc::new(|_, _, _call| Err(ServiceError::Transport("upstream boom".into())));
        register_from_def(
            ServiceSpec {
                name: "proxy-real-error".into(),
                owner: "proxy-real-error".into(),
                default_port: "80",
                runtimes_csv: "docker",
                endpoint: "http://x".into(),
                capabilities: &["backup".into()],
                backup_spec: Some(contract::backup::BackupSpec::paths(["/config".to_owned()])),
            },
            thunk,
        )
        .expect("def registers");

        let b = backend("proxy-real-error").expect("registered");
        let e = b
            .backup("main", None, None)
            .await
            .expect_err("real transport error is not swallowed by the fallback");
        assert!(e.to_string().contains("upstream boom"), "{e}");

        deregister_backend("proxy-real-error");
    }

    #[cfg(feature = "in-process")]
    #[tokio::test]
    async fn pbs_file_backup_rejects_empty_data_paths() {
        let env = BackupEnv::default();
        let pbs = PbsMethod;
        let instance = "cont";
        for rt in [Runtime::Docker, Runtime::Podman] {
            let e = pbs
                .backup(BackupContext {
                    runtime: rt,
                    instance,
                    provider: "abs",
                    data_paths: &[],
                    exclude: &[],
                    env: &env,
                })
                .await
                .expect_err("no data_paths for pbs file backup");
            assert!(
                e.to_string().contains("no data_paths for pbs file backup"),
                "{e}"
            );
        }
    }

    #[cfg(feature = "in-process")]
    #[test]
    fn stamp_is_nonempty_numeric() {
        let s = stamp();
        assert!(!s.is_empty());
        assert!(s.chars().all(|c| c.is_ascii_digit()), "{s}");
    }

    #[test]
    fn service_capability_serializes_snake_case() {
        assert_eq!(
            serde_json::to_string(&ServiceCapability::Deploy).unwrap(),
            "\"deploy\""
        );
        assert_eq!(
            serde_json::to_string(&ServiceCapability::Configure).unwrap(),
            "\"configure\""
        );
        let back: ServiceCapability = serde_json::from_str("\"restore\"").unwrap();
        assert_eq!(back, ServiceCapability::Restore);
    }

    #[test]
    fn service_provider_round_trips_via_string() {
        let p = ServiceProvider {
            name: "abs".into(),
            runtimes: vec![Runtime::Docker, Runtime::Lxc],
            default_port: 8080,
            endpoint: "http://abs".into(),
            capabilities: vec![ServiceCapability::Backup, ServiceCapability::Status],
        };
        let s = serde_json::to_string(&p).unwrap();
        let back: ServiceProvider = serde_json::from_str(&s).unwrap();
        assert_eq!(back.name, "abs");
        assert_eq!(back.runtimes, vec![Runtime::Docker, Runtime::Lxc]);
        assert_eq!(back.default_port, 8080);
        assert_eq!(back.endpoint, "http://abs");
        assert_eq!(
            back.capabilities,
            vec![ServiceCapability::Backup, ServiceCapability::Status]
        );
    }

    #[cfg(feature = "in-process")]
    #[tokio::test]
    async fn run_succeeds_on_zero_exit() {
        BackupEnv::default()
            .run("sh", &["-c".into(), "exit 0".into()])
            .await
            .expect("zero exit is Ok");
    }

    #[cfg(feature = "in-process")]
    #[tokio::test]
    async fn run_maps_nonzero_exit_to_transport_error() {
        let e = BackupEnv::default()
            .run("sh", &["-c".into(), "exit 3".into()])
            .await
            .expect_err("non-zero exit errors");
        assert!(matches!(e, ServiceError::Transport(_)), "{e}");
        assert!(e.to_string().contains("failed"), "{e}");
    }

    #[cfg(feature = "in-process")]
    #[tokio::test]
    async fn run_maps_spawn_failure_to_transport_error() {
        let e = BackupEnv::default()
            .run("orca-nonexistent-binary-xyz123", &[])
            .await
            .expect_err("missing binary cannot spawn");
        assert!(matches!(e, ServiceError::Transport(_)), "{e}");
        assert!(e.to_string().contains("spawn"), "{e}");
    }

    #[cfg(feature = "in-process")]
    #[tokio::test]
    async fn tar_backup_builds_and_runs_both_runtime_branches() {
        let env = BackupEnv::default();
        let tar = TarMethod;
        let instance = "orca-cov-absent-instance";
        let paths = ["/config".to_owned()];
        for rt in [Runtime::Docker, Runtime::Lxc] {
            let e = tar
                .backup(BackupContext {
                    runtime: rt,
                    instance,
                    provider: "abs",
                    data_paths: &paths,
                    exclude: &[],
                    env: &env,
                })
                .await
                .expect_err("no such instance / no runtime binary");
            assert!(matches!(e, ServiceError::Transport(_)), "{rt:?}: {e}");
        }
    }

    #[cfg(feature = "in-process")]
    fn fake_cli(copy_succeeds: bool) -> (tempfile::TempDir, std::path::PathBuf) {
        let dir = tempfile::tempdir().expect("tempdir");
        let log = dir.path().join("calls.log");
        let cp_exit = if copy_succeeds { 0 } else { 9 };
        for (name, body) in [
            (
                "docker",
                format!(
                    "#!/bin/sh\necho \"docker $@\" >> {}\n\
                     case \"$1\" in stop|start) exit 0 ;; *) exit {cp_exit} ;; esac\n",
                    log.display()
                ),
            ),
            (
                "tar",
                format!("#!/bin/sh\necho \"tar $@\" >> {}\nexit 0\n", log.display()),
            ),
        ] {
            let p = dir.path().join(name);
            std::fs::write(&p, body).expect("write fake");
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755))
                    .expect("chmod");
            }
        }
        (dir, log)
    }

    #[cfg(feature = "in-process")]
    #[tokio::test]
    async fn a_container_tar_restore_stops_the_unit_before_writing_to_it() {
        let (dir, log) = fake_cli(true);
        let env = BackupEnv {
            path: Some(dir.path().into()),
            ..BackupEnv::default()
        };

        TarMethod
            .restore(
                BackupContext {
                    runtime: Runtime::Docker,
                    instance: "sonarr",
                    provider: "abs",
                    data_paths: &[],
                    exclude: &[],
                    env: &env,
                },
                &BackupArtifact {
                    path: "/var/tmp/orca-backups/abs-sonarr-1.tar.gz".into(),
                    ..Default::default()
                },
            )
            .await
            .expect("fake docker succeeds");

        let calls = std::fs::read_to_string(&log).unwrap_or_default();
        let lines: Vec<&str> = calls.lines().collect();
        let at = |needle: &str| lines.iter().position(|l| l.starts_with(needle));

        let stage = at("tar xzf").expect("staged host-side");
        let stop = at("docker stop sonarr").expect("stopped");
        let copy = at("docker cp").expect("copied in");
        let start = at("docker start sonarr").expect("restarted");

        assert!(stop < copy, "must STOP before writing: {lines:?}");
        assert!(copy < start, "must restart AFTER writing: {lines:?}");
        assert!(stage < copy, "staging precedes the copy: {lines:?}");
        assert!(
            !lines.iter().any(|l| l.starts_with("docker exec")),
            "a quiesced restore must not exec inside the unit: {lines:?}"
        );
    }

    #[cfg(feature = "in-process")]
    #[tokio::test]
    async fn the_copy_takes_the_staging_directory_contents_not_the_directory() {
        let (dir, log) = fake_cli(true);
        let env = BackupEnv {
            path: Some(dir.path().into()),
            ..BackupEnv::default()
        };
        TarMethod
            .restore(
                BackupContext {
                    runtime: Runtime::Docker,
                    instance: "sonarr",
                    provider: "abs",
                    data_paths: &[],
                    exclude: &[],
                    env: &env,
                },
                &BackupArtifact {
                    path: "/var/tmp/x.tar.gz".into(),
                    ..Default::default()
                },
            )
            .await
            .expect("ok");
        let calls = std::fs::read_to_string(&log).unwrap_or_default();
        let cp = calls
            .lines()
            .find(|l| l.starts_with("docker cp"))
            .expect("cp present")
            .to_owned();
        assert!(cp.contains("/. "), "must copy CONTENTS: {cp}");
        assert!(cp.trim_end().ends_with("sonarr:/"), "{cp}");
    }

    #[cfg(feature = "in-process")]
    #[tokio::test]
    async fn a_failed_container_restore_still_restarts_the_unit() {
        let (dir, log) = fake_cli(false);
        let env = BackupEnv {
            path: Some(dir.path().into()),
            ..BackupEnv::default()
        };
        let e = TarMethod
            .restore(
                BackupContext {
                    runtime: Runtime::Docker,
                    instance: "sonarr",
                    provider: "abs",
                    data_paths: &[],
                    exclude: &[],
                    env: &env,
                },
                &BackupArtifact {
                    path: "/var/tmp/x.tar.gz".into(),
                    ..Default::default()
                },
            )
            .await
            .expect_err("copy fails");
        let calls = std::fs::read_to_string(&log).unwrap_or_default();
        assert!(
            calls.lines().any(|l| l.starts_with("docker start sonarr")),
            "a failed restore is exactly when the old version must come back \
             up: {calls}"
        );
        let m = e.to_string();
        assert!(m.contains("restore FAILED"), "{m}");
        assert!(m.contains("previous data"), "{m}");
    }

    #[cfg(feature = "in-process")]
    #[tokio::test]
    async fn an_lxc_restore_stays_on_its_live_transport() {
        let dir = tempfile::tempdir().expect("tempdir");
        let log = dir.path().join("calls.log");
        let pct = dir.path().join("pct");
        std::fs::write(
            &pct,
            format!("#!/bin/sh\necho \"pct $@\" >> {}\nexit 0\n", log.display()),
        )
        .expect("write");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&pct, std::fs::Permissions::from_mode(0o755)).expect("chmod");
        }
        let env = BackupEnv {
            path: Some(dir.path().into()),
            ..BackupEnv::default()
        };

        TarMethod
            .restore(
                BackupContext {
                    runtime: Runtime::Lxc,
                    instance: "113",
                    provider: "abs",
                    data_paths: &[],
                    exclude: &[],
                    env: &env,
                },
                &BackupArtifact {
                    path: "/var/tmp/x.tar.gz".into(),
                    ..Default::default()
                },
            )
            .await
            .expect("ok");
        let calls = std::fs::read_to_string(&log).unwrap_or_default();
        assert!(calls.contains("pct push"), "{calls}");
        assert!(calls.contains("pct exec"), "{calls}");
        assert!(
            !calls.contains("pct stop"),
            "stopping an LXC breaks push/exec, the transport this path needs: {calls}"
        );
    }

    #[cfg(feature = "in-process")]
    #[test]
    fn tar_excludes_precede_the_paths_they_apply_to() {
        let cmd = TarMethod::tar_cmd(
            &["/config".to_owned(), "/data".to_owned()],
            &["/config/cache".to_owned()],
        );
        let ex = cmd.find("--exclude=").expect("exclude present");
        let first_path = cmd.find("'/config'").expect("path present");
        assert!(ex < first_path, "{cmd}");
        assert!(cmd.contains("--exclude='/config/cache'"), "{cmd}");
    }

    #[cfg(feature = "in-process")]
    #[test]
    fn tar_quotes_paths_so_a_space_cannot_split_one_in_two() {
        let cmd = TarMethod::tar_cmd(&["/mnt/My Data".to_owned()], &[]);
        assert!(cmd.contains("'/mnt/My Data'"), "{cmd}");
        let nasty = TarMethod::tar_cmd(&["/a'b".to_owned()], &[]);
        assert!(nasty.contains(r"'/a'\''b'"), "{nasty}");
    }

    #[cfg(feature = "in-process")]
    #[test]
    fn a_restore_reads_back_exactly_what_the_backup_wrote() {
        let backup = PbsMethod::backup_args("abs", "node-12", &["/config".to_owned()], &[]);
        let archive = backup
            .iter()
            .find(|a| a.ends_with(".pxar:/config"))
            .expect("archive spec present")
            .split(':')
            .next()
            .expect("archive name")
            .to_owned();
        let restore = PbsMethod::restore_args("host/abs-node-12/latest", "/config");
        assert_eq!(restore[2], archive, "backup wrote `{archive}`");
        assert_eq!(restore[0], "restore");
        assert_eq!(restore[1], "host/abs-node-12/latest");
        assert_eq!(restore[3], "/config");
    }

    #[cfg(feature = "in-process")]
    #[test]
    fn a_snapshot_resolves_from_the_artifact_a_backup_recorded() {
        assert_eq!(
            PbsMethod::snapshot_from("pbs:host/abs-node-12", "1759300000").as_deref(),
            Some("host/abs-node-12/1759300000")
        );
        assert_eq!(
            PbsMethod::snapshot_from("pbs:host/abs-node-12", "").as_deref(),
            Some("host/abs-node-12/latest")
        );
        assert_eq!(
            PbsMethod::snapshot_from("pbs:host/abs-node-12/2026-10-01T00:00:00Z", "99").as_deref(),
            Some("host/abs-node-12/2026-10-01T00:00:00Z")
        );
    }

    #[cfg(feature = "in-process")]
    #[test]
    fn a_foreign_artifact_is_refused_not_guessed_at() {
        assert_eq!(
            PbsMethod::snapshot_from("/var/tmp/orca-backups/abs-cont-123.tar.gz", "1"),
            None
        );
        assert_eq!(PbsMethod::snapshot_from("pbs:", "1"), None);
        assert_eq!(PbsMethod::snapshot_from("", "1"), None);
    }

    #[cfg(feature = "in-process")]
    #[test]
    fn a_restore_target_is_mounted_writable_unlike_a_backup_source() {
        let w = PbsMethod::containerize_writable(
            &BackupEnv::default(),
            "img",
            &["/config".to_owned()],
            &["restore".to_owned()],
        );
        assert!(
            w.windows(2)
                .any(|p| p[0] == "-v" && p[1] == "/config:/config"),
            "{w:?}"
        );
        assert!(!w.iter().any(|a| a.ends_with(":ro")), "{w:?}");
        let r = PbsMethod::containerize(
            &BackupEnv::default(),
            "img",
            &["/config".to_owned()],
            &["backup".to_owned()],
        );
        assert!(
            r.windows(2)
                .any(|p| p[0] == "-v" && p[1] == "/config:/config:ro"),
            "{r:?}"
        );
    }

    #[cfg(feature = "in-process")]
    #[test]
    fn a_failed_restore_and_a_failed_restart_are_reported_separately() {
        let t = || ServiceError::Transport("boom".into());
        let r = || ServiceError::Transport("no start".into());

        let e = settle("abs", "cont", Ok(()), Err(r())).unwrap_err();
        let m = e.to_string();
        assert!(m.contains("RESTORED"), "{m}");
        assert!(m.contains("start the service"), "{m}");

        let m = settle("abs", "cont", Err(t()), Ok(()))
            .unwrap_err()
            .to_string();
        assert!(m.contains("restore FAILED"), "{m}");
        assert!(m.contains("previous data"), "{m}");

        let m = settle("abs", "cont", Err(t()), Err(r()))
            .unwrap_err()
            .to_string();
        assert!(m.contains("DOWN"), "{m}");
        assert!(m.contains("unknown state"), "{m}");

        assert!(settle("abs", "cont", Ok(()), Ok(())).is_ok());
    }

    #[cfg(feature = "in-process")]
    #[tokio::test]
    async fn a_whole_guest_restore_is_refused_with_the_command_to_run() {
        let env = BackupEnv::default();
        for rt in [Runtime::Lxc, Runtime::Vm] {
            let e = PbsMethod
                .restore(
                    BackupContext {
                        runtime: rt,
                        instance: "113",
                        provider: "abs",
                        data_paths: &[],
                        exclude: &[],
                        env: &env,
                    },
                    &BackupArtifact::default(),
                )
                .await
                .expect_err("must refuse");
            assert!(matches!(e, ServiceError::Unsupported(..)), "{rt:?}: {e}");
            let m = e.to_string();
            assert!(m.contains("pct restore"), "{rt:?}: {m}");
            assert!(m.contains("qmrestore"), "{rt:?}: {m}");
        }
    }

    #[cfg(feature = "in-process")]
    #[tokio::test]
    async fn a_restore_stops_the_unit_before_touching_its_files() {
        let dir = tempfile::tempdir().expect("tempdir");
        let log = dir.path().join("calls.log");
        let fake = dir.path().join("docker");
        std::fs::write(
            &fake,
            format!(
                "#!/bin/sh\necho \"$@\" >> {}\ncase \"$1\" in stop|start) exit 0 ;; *) exit 9 ;; esac\n",
                log.display()
            ),
        )
        .expect("write fake docker");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).expect("chmod");
        }
        let env = BackupEnv {
            path: Some(dir.path().into()),
            ..BackupEnv::default()
        };

        let paths = ["/config".to_owned()];
        let e = PbsMethod
            .restore(
                BackupContext {
                    runtime: Runtime::Docker,
                    instance: "sonarr",
                    provider: "abs",
                    data_paths: &paths,
                    exclude: &[],
                    env: &env,
                },
                &BackupArtifact {
                    path: "pbs:host/abs-sonarr".into(),
                    timestamp: "1759300000".into(),
                    ..Default::default()
                },
            )
            .await
            .expect_err("fake client exits 9");

        let calls = std::fs::read_to_string(&log).unwrap_or_default();
        let lines: Vec<&str> = calls.lines().collect();
        assert!(
            lines.first().is_some_and(|l| l.starts_with("stop sonarr")),
            "the unit must be STOPPED first: {lines:?}"
        );
        assert!(
            lines.last().is_some_and(|l| l.starts_with("start sonarr")),
            "the unit must be restarted even though the restore failed: {lines:?}"
        );
        let m = e.to_string();
        assert!(m.contains("restore FAILED"), "{m}");
    }

    #[cfg(feature = "in-process")]
    #[test]
    fn the_containerized_client_runs_the_identical_client_argv() {
        let client = PbsMethod::backup_args(
            "radarr",
            "node-12",
            &["/config".to_owned()],
            &["/config/MediaCover".to_owned()],
        );
        let wrapped = PbsMethod::containerize(
            &BackupEnv::default(),
            "img",
            &["/config".to_owned()],
            &client,
        );
        let at = wrapped
            .iter()
            .position(|a| a == "proxmox-backup-client")
            .expect("client invoked");
        assert_eq!(&wrapped[at + 1..], &client[..]);
    }

    #[cfg(feature = "in-process")]
    #[test]
    fn sources_mount_at_the_same_path_read_only() {
        let wrapped = PbsMethod::containerize(
            &BackupEnv::default(),
            "img",
            &["/config".to_owned(), "/opt/halvor".to_owned()],
            &["backup".to_owned()],
        );
        let mounts: Vec<&String> = wrapped
            .iter()
            .enumerate()
            .filter(|(i, _)| *i > 0 && wrapped[i - 1] == "-v")
            .map(|(_, v)| v)
            .collect();
        assert_eq!(
            mounts,
            vec!["/config:/config:ro", "/opt/halvor:/opt/halvor:ro"]
        );
        assert!(mounts.iter().all(|m| m.ends_with(":ro")), "{mounts:?}");
    }

    #[cfg(feature = "in-process")]
    #[test]
    fn the_pbs_password_never_appears_in_argv() {
        const SECRET: &str = "hunter2-should-never-appear";
        let env = BackupEnv::from_lookup(|key| match key {
            "PBS_REPOSITORY" => Some("pbs@host:store".into()),
            "PBS_PASSWORD" => Some(SECRET.into()),
            _ => None,
        });
        let wrapped = PbsMethod::containerize(&env, "img", &[], &["backup".to_owned()]);
        assert!(
            !wrapped.iter().any(|a| a.contains(SECRET)),
            "secret leaked into argv: {wrapped:?}"
        );
        let forwarded: Vec<&String> = wrapped
            .windows(2)
            .filter(|w| w[0] == "-e")
            .map(|w| &w[1])
            .collect();
        assert!(forwarded.iter().all(|v| !v.contains('=')), "{wrapped:?}");
        assert!(
            forwarded.iter().any(|v| *v == "PBS_PASSWORD"),
            "{wrapped:?}"
        );
        assert!(
            forwarded.iter().any(|v| *v == "PBS_REPOSITORY"),
            "{wrapped:?}"
        );
    }

    #[cfg(feature = "in-process")]
    #[test]
    fn an_absent_pbs_variable_is_not_forwarded_as_an_empty_one() {
        let env = BackupEnv::from_lookup(|key| {
            (key == "PBS_REPOSITORY").then(|| "pbs@host:store".into())
        });
        assert_eq!(env.pbs_inherited, vec!["PBS_REPOSITORY"]);
        let wrapped = PbsMethod::containerize(&env, "img", &[], &["backup".to_owned()]);
        assert!(
            !wrapped.iter().any(|a| a == "PBS_FINGERPRINT"),
            "{wrapped:?}"
        );
        assert!(!wrapped.iter().any(|a| a == "PBS_PASSWORD"), "{wrapped:?}");
    }

    #[cfg(feature = "in-process")]
    #[test]
    fn the_container_is_throwaway_and_non_interactive() {
        let wrapped =
            PbsMethod::containerize(&BackupEnv::default(), "img", &[], &["backup".to_owned()]);
        assert_eq!(wrapped[0], "run");
        assert!(wrapped.contains(&"--rm".to_owned()), "{wrapped:?}");
        assert!(wrapped.contains(&"-i".to_owned()), "{wrapped:?}");
        assert!(!wrapped.contains(&"-t".to_owned()), "{wrapped:?}");
    }

    #[cfg(feature = "in-process")]
    #[test]
    fn the_image_is_overridable_and_defaults_to_debian() {
        assert!(PbsMethod::client_image(&BackupEnv::default()).starts_with("debian:"));
        let env = BackupEnv {
            pbs_client_image: Some("my/pbs:1".to_owned()),
            ..BackupEnv::default()
        };
        assert_eq!(PbsMethod::client_image(&env), "my/pbs:1");
    }

    #[cfg(feature = "in-process")]
    #[test]
    fn pbs_file_backup_passes_every_exclude_as_its_own_flag() {
        let args = PbsMethod::backup_args(
            "radarr",
            "node-12",
            &["/config".to_owned()],
            &[
                "/config/MediaCover".to_owned(),
                "/config/Backups".to_owned(),
                "/config/logs".to_owned(),
            ],
        );
        let flags: Vec<&String> = args
            .iter()
            .enumerate()
            .filter(|(i, _)| i > &0 && args[i - 1] == "--exclude")
            .map(|(_, v)| v)
            .collect();
        assert_eq!(
            flags,
            vec!["/config/MediaCover", "/config/Backups", "/config/logs"]
        );
        assert_eq!(args.iter().filter(|a| *a == "--exclude").count(), 3);
    }

    #[cfg(feature = "in-process")]
    #[test]
    fn pbs_file_backup_lands_in_a_per_unit_group() {
        let args = PbsMethod::backup_args("radarr", "node-12", &["/config".to_owned()], &[]);
        let at = |flag: &str| {
            args.iter()
                .position(|a| a == flag)
                .map(|i| args[i + 1].clone())
        };
        assert_eq!(at("--backup-type").as_deref(), Some("host"));
        assert_eq!(at("--backup-id").as_deref(), Some("radarr-node-12"));
        assert_eq!(args[0], "backup");
        assert_eq!(args[1], "config.pxar:/config");
    }

    #[cfg(feature = "in-process")]
    #[test]
    fn a_backup_id_is_always_something_pbs_will_accept() {
        assert_eq!(
            PbsMethod::backup_id("immich/db", "node-11 stack"),
            "immich-db-node-11-stack"
        );
        assert_eq!(PbsMethod::backup_id("/weird/", "//x//"), "weird-x");
        assert_eq!(PbsMethod::backup_id("radarr", ""), "radarr");
        assert_eq!(PbsMethod::backup_id("radarr", "   "), "radarr");
        assert_eq!(PbsMethod::backup_id("///", ""), "orca");
    }

    #[cfg(feature = "in-process")]
    #[test]
    fn vzdump_honors_the_same_excludes_under_its_own_spelling() {
        let args = PbsMethod::vzdump_args("102", "pbs", &["/var/lib/docker".to_owned()]);
        assert_eq!(args[0], "102");
        assert!(
            args.windows(2)
                .any(|w| w[0] == "--storage" && w[1] == "pbs")
        );
        assert!(
            args.windows(2)
                .any(|w| w[0] == "--exclude-path" && w[1] == "/var/lib/docker"),
            "{args:?}"
        );
    }

    #[cfg(feature = "in-process")]
    #[test]
    fn empty_and_blank_excludes_are_dropped_not_passed_through() {
        let args = PbsMethod::backup_args(
            "p",
            "i",
            &["/data".to_owned()],
            &[String::new(), "  ".to_owned(), " /data/cache ".to_owned()],
        );
        assert_eq!(args.iter().filter(|a| *a == "--exclude").count(), 1);
        assert!(args.contains(&"/data/cache".to_owned()), "{args:?}");
    }

    #[cfg(feature = "in-process")]
    struct Capture(Arc<std::sync::Mutex<Vec<String>>>);

    #[cfg(feature = "in-process")]
    impl BackupMethod for Capture {
        fn name(&self) -> &'static str {
            "capture"
        }
        fn backup<'a>(
            &'a self,
            ctx: BackupContext<'a>,
        ) -> BoxFuture<'a, Result<BackupArtifact, ServiceError>> {
            let seen = Arc::clone(&self.0);
            Box::pin(async move {
                *seen.lock().unwrap_or_else(PoisonError::into_inner) = ctx.exclude.to_vec();
                Ok(BackupArtifact {
                    service: ctx.provider.to_owned(),
                    instance: ctx.instance.to_owned(),
                    path: "captured".into(),
                    ..Default::default()
                })
            })
        }
        fn restore<'a>(
            &'a self,
            _ctx: BackupContext<'a>,
            _from: &'a BackupArtifact,
        ) -> BoxFuture<'a, Result<(), ServiceError>> {
            Box::pin(async move { Ok(()) })
        }
    }

    #[cfg(feature = "in-process")]
    #[tokio::test]
    async fn a_backends_declared_excludes_reach_the_method() {
        use contract::backup::{BackupSpec, BackupStrategy};
        struct Picky;
        impl ServiceBackend for Picky {
            fn provider(&self) -> &'static str {
                "picky"
            }
            fn runtimes(&self) -> Vec<Runtime> {
                vec![Runtime::Docker]
            }
            fn default_port(&self) -> u16 {
                0
            }
            fn backup_spec(&self) -> BackupSpec {
                BackupSpec {
                    include: vec!["/config".to_owned()],
                    exclude: vec!["/config/cache".to_owned()],
                    strategies: vec![BackupStrategy::Paths],
                    secret: false,
                }
            }
        }

        let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
        register_method(Arc::new(Capture(Arc::clone(&seen))));
        Picky
            .backup("inst", Some(Runtime::Docker), Some("capture"))
            .await
            .expect("captured");
        assert_eq!(
            *seen.lock().unwrap_or_else(PoisonError::into_inner),
            vec!["/config/cache".to_owned()],
            "the backend's declared excludes must reach the method"
        );
    }

    #[cfg(feature = "in-process")]
    #[tokio::test]
    async fn pbs_backup_guest_branch_runs_vzdump() {
        let env = BackupEnv::default();
        let pbs = PbsMethod;
        let instance = "100";
        for rt in [Runtime::Lxc, Runtime::Vm] {
            let e = pbs
                .backup(BackupContext {
                    runtime: rt,
                    instance,
                    provider: "abs",
                    data_paths: &[],
                    exclude: &[],
                    env: &env,
                })
                .await
                .expect_err("vzdump absent in CI");
            assert!(matches!(e, ServiceError::Transport(_)), "{rt:?}: {e}");
        }
    }

    #[cfg(feature = "in-process")]
    #[tokio::test]
    async fn pbs_file_backup_branch_runs_backup_client() {
        let empty = tempfile::tempdir().expect("tempdir");
        let env = BackupEnv {
            path: Some(empty.path().into()),
            ..BackupEnv::default()
        };

        let pbs = PbsMethod;
        let paths = ["/config".to_owned(), "/data".to_owned()];
        let e = pbs
            .backup(BackupContext {
                runtime: Runtime::Docker,
                instance: "cont",
                provider: "abs",
                data_paths: &paths,
                exclude: &[],
                env: &env,
            })
            .await
            .expect_err("neither client nor container runtime on PATH");
        assert!(matches!(e, ServiceError::Unsupported(..)), "{e}");
        let msg = e.to_string();
        assert!(msg.contains("proxmox-backup-client"), "{msg}");
        assert!(msg.contains("musl"), "{msg}");
    }

    #[cfg(feature = "in-process")]
    #[tokio::test]
    async fn the_container_runtime_is_used_when_the_client_is_absent() {
        let dir = tempfile::tempdir().expect("tempdir");
        let fake = dir.path().join("docker");
        std::fs::write(&fake, "#!/bin/sh\nexit 7\n").expect("write fake docker");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755))
                .expect("chmod fake docker");
        }
        let env = BackupEnv {
            path: Some(dir.path().into()),
            ..BackupEnv::default()
        };

        let paths = ["/config".to_owned()];
        let e = PbsMethod
            .backup(BackupContext {
                runtime: Runtime::Docker,
                instance: "cont",
                provider: "abs",
                data_paths: &paths,
                exclude: &[],
                env: &env,
            })
            .await
            .expect_err("fake docker exits 7");
        assert!(
            matches!(e, ServiceError::Transport(_)),
            "a reachable container runtime must be ATTEMPTED, not refused: {e}"
        );
    }

    struct Minimal;
    impl ServiceBackend for Minimal {
        fn provider(&self) -> &'static str {
            "minimal"
        }
        fn runtimes(&self) -> Vec<Runtime> {
            Vec::new()
        }
        fn default_port(&self) -> u16 {
            0
        }
    }

    #[cfg(feature = "in-process")]
    #[tokio::test]
    async fn generic_backup_errors_without_a_runtime() {
        let e = Minimal
            .backup("main", None, None)
            .await
            .expect_err("no runtime to select");
        assert!(
            e.to_string().contains("no runtime to back up against"),
            "{e}"
        );
    }

    #[cfg(feature = "in-process")]
    #[test]
    fn a_secret_backup_refuses_a_method_that_does_not_encrypt() {
        let spec = contract::backup::BackupSpec::paths(["/config".to_owned()]).with_secret(true);
        let e = refuse_unencrypted_secret(&spec, &TarMethod).unwrap_err();
        assert!(e.to_string().contains("does not encrypt"), "{e}");
        refuse_unencrypted_secret(&spec.with_secret(false), &TarMethod).unwrap();
    }

    #[cfg(feature = "in-process")]
    #[tokio::test]
    async fn generic_restore_errors_without_a_runtime() {
        let e = Minimal
            .restore("main", None, None, &BackupArtifact::default())
            .await
            .expect_err("no runtime to select");
        assert!(
            e.to_string().contains("no runtime to restore against"),
            "{e}"
        );
    }

    #[cfg(feature = "in-process")]
    #[tokio::test]
    async fn trait_default_configure_status_workload_spec_are_unimplemented() {
        let routes = Routes::new();
        let e = Minimal
            .configure("main", &routes, "cfg")
            .await
            .expect_err("default");
        assert_eq!(e.to_string(), "`minimal.configure` not yet implemented");
        let e = Minimal.status("main", &routes).await.expect_err("default");
        assert_eq!(e.to_string(), "`minimal.status` not yet implemented");
        let e = Minimal
            .workload_spec(Runtime::Docker, "main", &routes)
            .await
            .expect_err("default");
        assert_eq!(e.to_string(), "`minimal.workload_spec` not yet implemented");
    }

    #[cfg(feature = "in-process")]
    #[tokio::test]
    async fn generic_backup_uses_the_runtime_override_it_is_given() {
        let e = Minimal
            .backup("orca-cov-absent", Some(Runtime::Docker), None)
            .await
            .expect_err("no data_paths");
        assert!(e.to_string().contains("no data_paths"), "{e}");
    }

    #[test]
    fn backup_artifact_serializes_all_fields() {
        let a = BackupArtifact {
            service: "abs".into(),
            instance: "main".into(),
            path: "/p".into(),
            timestamp: "20250101-000000".into(),
            size_bytes: 42,
            checksum: "deadbeef".into(),
        };
        let s = serde_json::to_string(&a).unwrap();
        let back: BackupArtifact = serde_json::from_str(&s).unwrap();
        assert_eq!(back.size_bytes, 42);
        assert_eq!(back.checksum, "deadbeef");
        assert_eq!(back.service, "abs");
        assert_eq!(back.timestamp, "20250101-000000");
    }
}
