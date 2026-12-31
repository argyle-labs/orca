use plugin_toolkit::service::{BackupArtifact, ServiceProvider};

#[orca::object(no_clone)]
pub struct ServiceListOutput {
    pub providers: Vec<ServiceProvider>,
    #[orca(
        skip_if_none,
        description = "Opaque cursor for the next page, or absent on the last page."
    )]
    pub next_cursor: Option<String>,
    #[orca(skip_if_none, description = "Total providers across all pages.")]
    pub total: Option<u64>,
}

#[orca::object(args, no_debug)]
#[orca(default)]
pub struct EndpointArgs {
    #[arg(long)]
    #[orca(description = "Service provider name, e.g. `audiobookshelf`.")]
    pub service: String,
    #[arg(long)]
    #[orca(description = "Instance name, unique within the provider.")]
    pub instance: String,
    #[arg(long = "route")]
    #[orca(
        description = "Reachability routes, repeatable, each `kind:scheme://host[:port]` — e.g. `lan_v4:http://10.0.0.5:8990`, `fqdn:https://sonarr.example.com`, `tailscale_v4:http://100.64.0.5:8990`, `wireguard_v4:http://10.0.0.5:8990`. `kind` is any label (nothing whitelists kinds); the `lan_v4` route's port is the host bind for `workload_spec`, the rest are reach paths. Order is priority (index 0 = primary)."
    )]
    pub routes: Vec<String>,
    #[arg(long, default_value = "")]
    #[orca(description = "Deploy-target host the instance runs on.")]
    pub host: String,
    #[arg(long)]
    #[orca(
        description = "Runtime the instance runs as (`docker`/`podman`/`lxc`/`vm`). Drives the backup path; absent = the backend's first declared runtime."
    )]
    pub runtime: Option<String>,
    #[arg(long)]
    #[orca(
        description = "Backup method override (`tar`/`pbs`/…). Absent = auto-select (a Proxmox LXC/VM with PBS available routes to `pbs`, else `tar`)."
    )]
    pub method: Option<String>,
    #[arg(long, default_value = "")]
    #[orca(description = "API token / credential.")]
    pub token: String,
}

impl std::fmt::Debug for EndpointArgs {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EndpointArgs")
            .field("service", &self.service)
            .field("instance", &self.instance)
            .field("routes", &self.routes)
            .field("host", &self.host)
            .field("runtime", &self.runtime)
            .field("method", &self.method)
            .field("token", &"<redacted>")
            .finish()
    }
}

#[orca::object(
    args,
    copy,
    eq,
    rename_all = "snake_case",
    description = "The `service.create` action."
)]
pub enum ServiceCreateAction {
    #[orca(description = "Build the backend's `WorkloadSpec` and place it on a deploy target.")]
    Deploy,
    #[orca(description = "Snapshot a service instance's config/data into a restorable artifact.")]
    Backup,
}

#[orca::object(args, no_clone)]
#[orca(default)]
pub struct ServiceCreateArgs {
    #[arg(long, value_enum)]
    #[orca(description = "Which create action to run: `deploy` or `backup`.")]
    pub action: Option<ServiceCreateAction>,
    #[command(flatten)]
    pub endpoint: EndpointArgs,
    #[arg(long)]
    #[orca(
        description = "`deploy`: UUID of the deploy target to launch on (see `deploy.list`). Absent = the single target matching `--host` + `--runtime`."
    )]
    pub target_id: Option<utils::id::Id>,
    #[arg(long)]
    #[orca(
        description = "`deploy`: also publish every port on `127.0.0.1`, for same-host clients such as a reverse proxy whose upstream is loopback."
    )]
    pub loopback_publish: bool,
}

#[orca::object(no_clone)]
pub struct BackupOutput {
    pub artifact: BackupArtifact,
}

#[orca::object(
    args,
    copy,
    eq,
    rename_all = "snake_case",
    description = "The `service.update` action."
)]
pub enum ServiceUpdateAction {
    #[orca(description = "Apply service-specific configuration to an instance idempotently.")]
    Configure,
    #[orca(description = "Restore a service instance from a backup artifact path.")]
    Restore,
}

#[orca::object(args, no_clone)]
#[orca(default)]
pub struct ServiceUpdateArgs {
    #[arg(long, value_enum)]
    #[orca(description = "Which update action to run: `configure` or `restore`.")]
    pub action: Option<ServiceUpdateAction>,
    #[command(flatten)]
    pub endpoint: EndpointArgs,
    #[arg(long, default_value = "{}")]
    #[orca(default)]
    #[orca(
        description = "`configure`: service-specific configuration payload (JSON the backend interprets). Defaults to `{}`."
    )]
    pub config: String,
    #[arg(long)]
    #[orca(description = "`restore`: path of the backup artifact to restore from.")]
    pub from: Option<String>,
}

#[orca::object(copy)]
pub struct OkOutput {
    pub ok: bool,
}

#[orca::object(args, no_clone, no_debug)]
#[orca(default)]
pub struct ServiceHealthArgs {
    #[arg(long)]
    #[orca(
        description = "Probe only this provider. Omit for the fleet-wide aggregate across every registered backend."
    )]
    pub service: Option<String>,
    #[arg(long, default_value = "")]
    #[orca(description = "Instance name for a single-provider probe.")]
    pub instance: String,
    #[arg(long = "route")]
    #[orca(
        description = "Reachability routes for a single-provider probe, repeatable, each `kind:scheme://host[:port]` (see `service.deploy --route`). Probed in priority order until one answers."
    )]
    pub routes: Vec<String>,
    #[arg(long, default_value = "")]
    #[orca(description = "Deploy-target host the instance runs on, for a single-provider probe.")]
    pub host: String,
    #[arg(long, default_value = "")]
    #[orca(description = "API token / credential for a single-provider probe.")]
    pub token: String,
    #[arg(long)]
    #[orca(
        description = "Per-backend probe timeout in milliseconds (clamped to [100, 5000]; default 1000). Bounds the aggregate so one slow backend can't stall it."
    )]
    pub timeout_ms: Option<u64>,
}

impl std::fmt::Debug for ServiceHealthArgs {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ServiceHealthArgs")
            .field("service", &self.service)
            .field("instance", &self.instance)
            .field("routes", &self.routes)
            .field("host", &self.host)
            .field("token", &"<redacted>")
            .field("timeout_ms", &self.timeout_ms)
            .finish()
    }
}

#[orca::object(
    omit_empty,
    no_clone,
    description = "One backend's projected health in the fleet aggregate."
)]
pub struct ServiceHealthRow {
    pub provider: String,
    #[orca(
        description = "Which registered instance this row reports on. `None` when the provider has no registered instance — the row is then a statement about the REGISTRY, not about the software's health (#615)."
    )]
    pub instance: Option<String>,
    pub health: contract::health::Health,
    pub detail: Option<String>,
    #[orca(default, description = "What this row needs, and the fixes.")]
    pub remedies: Vec<contract::Remedy>,
}

#[orca::object(no_clone)]
pub struct ServiceHealthOutput {
    #[orca(
        default,
        description = "One row per probed backend, sorted by provider name."
    )]
    pub services: Vec<ServiceHealthRow>,
    #[orca(
        default,
        skip_if = "Vec::is_empty",
        description = "Per-backend probe failures (timeouts, transport errors). Recorded, not fatal — a failing backend still appears in `services` as `unknown`."
    )]
    pub errors: Vec<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blank_target_id_fails_to_parse() {
        let parsed: Result<ServiceCreateArgs, _> =
            serde_json::from_value(serde_json::json!({ "targetId": "" }));
        assert!(parsed.is_err());
    }

    #[test]
    fn endpoint_args_deserialize_defaults() {
        let args: EndpointArgs =
            serde_json::from_str(r#"{"service":"svc","instance":"i"}"#).unwrap();
        assert_eq!(args.service, "svc");
        assert_eq!(args.instance, "i");
        assert!(args.routes.is_empty());
        assert_eq!(args.host, "");
        assert!(args.runtime.is_none());
        assert!(args.method.is_none());
        assert_eq!(args.token, "");
    }

    #[test]
    fn list_output_serializes_camel_case() {
        let out = ServiceListOutput {
            providers: vec![],
            next_cursor: None,
            total: None,
        };
        let v = serde_json::to_value(&out).unwrap();
        assert!(v["providers"].as_array().unwrap().is_empty());
    }

    #[test]
    fn ok_output_serializes() {
        let v = serde_json::to_value(OkOutput { ok: true }).unwrap();
        assert_eq!(v["ok"], true);
    }

    #[test]
    fn update_args_nest_endpoint_and_from() {
        let args: ServiceUpdateArgs = serde_json::from_str(
            r#"{"action":"restore","endpoint":{"service":"svc","instance":"i"},"from":"/tmp/backup.tar"}"#,
        )
        .unwrap();
        assert_eq!(args.action, Some(ServiceUpdateAction::Restore));
        assert_eq!(args.endpoint.service, "svc");
        assert_eq!(args.endpoint.instance, "i");
        assert_eq!(args.from.as_deref(), Some("/tmp/backup.tar"));
    }

    #[test]
    fn update_args_default_config_is_empty() {
        let args: ServiceUpdateArgs =
            serde_json::from_str(r#"{"endpoint":{"service":"svc","instance":"i"}}"#).unwrap();
        assert_eq!(args.config, "");
        assert_eq!(args.endpoint.service, "svc");
    }

    #[test]
    fn backup_output_wraps_artifact() {
        let out = BackupOutput {
            artifact: BackupArtifact {
                service: "svc".into(),
                instance: "i".into(),
                path: "/p".into(),
                ..Default::default()
            },
        };
        let v = serde_json::to_value(&out).unwrap();
        assert_eq!(v["artifact"]["service"], "svc");
        assert_eq!(v["artifact"]["path"], "/p");
    }
}
