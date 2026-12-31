use plugin_toolkit::service::{BackupArtifact, ServiceProvider};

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
    description = "What a service create does."
)]
#[orca::object(
    args,
    copy,
    eq,
    rename_all = "snake_case",
    description = "What a service update does."
)]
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

#[cfg(test)]
mod tests {
    use super::*;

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
}
