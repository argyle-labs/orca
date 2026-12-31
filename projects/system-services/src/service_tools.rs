use plugin_toolkit::deploy_target::{
    self, DeployCapability, DeployTarget, Runtime, TargetKind, publish::RoutesPublish,
};
use plugin_toolkit::service::{
    self, BackupArtifact, Route, Routes, ServiceProvider, ServiceStatus, parse_runtime,
};
use std::sync::Arc;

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

impl EndpointArgs {
    fn reach(&self) -> anyhow::Result<Routes> {
        build_routes(&self.routes)
    }

    fn runtime(&self) -> Option<Runtime> {
        self.runtime.as_deref().and_then(|s| parse_runtime(s).ok())
    }
}

fn build_routes(routes: &[String]) -> anyhow::Result<Routes> {
    routes.iter().map(|s| parse_route_arg(s)).collect()
}

fn parse_route_arg(spec: &str) -> anyhow::Result<Route> {
    let (kind, url) = spec
        .split_once(':')
        .ok_or_else(|| anyhow::anyhow!("route `{spec}`: expected `kind:scheme://host[:port]`"))?;
    parse_url_route(kind, url)
}

fn parse_url_route(kind: &str, url: &str) -> anyhow::Result<Route> {
    let (scheme, rest) = url
        .split_once("://")
        .ok_or_else(|| anyhow::anyhow!("route `{url}`: missing `scheme://`"))?;
    let authority = rest.split(['/', '?']).next().unwrap_or(rest);
    let (host, port) = split_host_port(authority)?;
    if host.is_empty() {
        anyhow::bail!("route `{url}`: empty host");
    }
    Ok(Route::new(kind, scheme, host, port))
}

fn split_host_port(authority: &str) -> anyhow::Result<(String, Option<u16>)> {
    if let Some(rest) = authority.strip_prefix('[') {
        let (host, tail) = rest
            .split_once(']')
            .ok_or_else(|| anyhow::anyhow!("route `{authority}`: unclosed IPv6 bracket"))?;
        let port = match tail.strip_prefix(':') {
            Some(p) => Some(
                p.parse::<u16>()
                    .map_err(|_| anyhow::anyhow!("route `{authority}`: invalid port `{p}`"))?,
            ),
            None => None,
        };
        return Ok((host.to_owned(), port));
    }
    Ok(authority
        .rsplit_once(':')
        .and_then(|(h, p)| p.parse::<u16>().ok().map(|port| (h.to_owned(), Some(port))))
        .unwrap_or_else(|| (authority.to_owned(), None)))
}

fn backend_for(name: &str) -> anyhow::Result<Arc<dyn service::ServiceBackend>> {
    service::backend(name).ok_or_else(|| anyhow::anyhow!("no service backend named `{name}`"))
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

struct MemberNames {
    host: String,
    aliases: Vec<String>,
    is_local: bool,
}

type MemberMatcher<'a> = dyn Fn(&MemberNames) -> bool + 'a;

fn resolve_member(host: &str, members: &[MemberNames]) -> anyhow::Result<Option<usize>> {
    let wanted = deploy_target::normalize_host(host);
    let local_spelling = matches!(
        wanted.as_str(),
        "" | "local" | "localhost" | "127.0.0.1" | "::1"
    );
    let exact = |m: &MemberNames| {
        (m.is_local && local_spelling) || deploy_target::normalize_host(&m.host) == wanted
    };
    let short = |name: &str| {
        let name = deploy_target::normalize_host(name);
        match name.parse::<std::net::IpAddr>() {
            Ok(_) => name,
            Err(_) => name.split('.').next().unwrap_or_default().to_owned(),
        }
    };
    let loose = |m: &MemberNames| {
        std::iter::once(&m.host)
            .chain(&m.aliases)
            .any(|name| !name.trim().is_empty() && short(name) == short(&wanted))
    };
    let matchers: [&MemberMatcher<'_>; 2] = [&exact, &loose];
    for matches in matchers {
        let found: Vec<usize> = members
            .iter()
            .enumerate()
            .filter(|(_, m)| matches(m))
            .map(|(i, _)| i)
            .collect();
        match found.as_slice() {
            [] => {}
            [only] => return Ok(Some(*only)),
            _ => anyhow::bail!("host `{host}` names more than one mesh member; use its exact name"),
        }
    }
    Ok(None)
}

fn same_host(a: &str, b: &str) -> bool {
    deploy_target::normalize_host(a) == deploy_target::normalize_host(b)
}

fn with_warning(detail: Option<String>, warning: &str) -> String {
    detail.filter(|d| !d.trim().is_empty()).map_or_else(
        || format!("warning: {warning}"),
        |d| format!("{d}; warning: {warning}"),
    )
}

fn select_deploy_target(
    candidates: Vec<(utils::id::Id, Arc<dyn DeployTarget>)>,
    target_id: Option<&str>,
    host: &str,
    runtime: Runtime,
) -> anyhow::Result<Arc<dyn DeployTarget>> {
    if let Some(raw) = target_id {
        if raw.trim().is_empty() {
            anyhow::bail!("`targetId` must not be blank");
        }
        let uuid = raw
            .parse::<utils::id::Id>()
            .map_err(|e| anyhow::anyhow!("`targetId`: {e}"))?;
        let target = candidates
            .into_iter()
            .find(|(u, _)| *u == uuid)
            .map(|(_, t)| t)
            .ok_or_else(|| anyhow::anyhow!("no deploy target with id `{uuid}`"))?;
        if !host.trim().is_empty() && !same_host(host, target.host()) {
            anyhow::bail!(
                "deploy target `{uuid}` is on host `{}`, not `{host}`",
                target.host()
            );
        }
        if target.runtime() != runtime || !target.supports(DeployCapability::Launch) {
            anyhow::bail!(
                "deploy target `{uuid}` ({}) cannot launch runtime `{}`",
                target.id().describe(),
                runtime.as_str()
            );
        }
        return Ok(target);
    }
    let mut matches: Vec<_> = candidates
        .into_iter()
        .filter(|(_, t)| {
            same_host(t.host(), host)
                && t.runtime() == runtime
                && t.supports(DeployCapability::Launch)
        })
        .collect();
    match matches.len() {
        0 => anyhow::bail!(
            "no deploy target on host `{host}` with runtime `{}` that can launch",
            runtime.as_str()
        ),
        1 => Ok(matches.remove(0).1),
        _ => {
            let ids: Vec<String> = matches.iter().map(|(u, _)| u.to_string()).collect();
            anyhow::bail!(
                "several deploy targets on host `{host}` with runtime `{}` can launch; pass `targetId`, one of: {}",
                runtime.as_str(),
                ids.join(", ")
            )
        }
    }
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

async fn probe(
    backend: Arc<dyn service::ServiceBackend>,
    instance: String,
    routes: Routes,
    timeout: std::time::Duration,
) -> (contract::health::Health, Option<String>, Option<String>) {
    use contract::health::Health;
    match tokio::time::timeout(timeout, backend.status(&instance, &routes)).await {
        Ok(Ok(status)) => {
            let health = if status.healthy {
                Health::Healthy
            } else {
                Health::Unhealthy
            };
            let detail = (!status.detail.is_empty()).then_some(status.detail);
            (health, detail, None)
        }
        Ok(Err(e)) => (Health::Unknown, None, Some(e.to_string())),
        Err(_) => (
            Health::Unknown,
            None,
            Some(format!(
                "status probe timed out after {}ms",
                timeout.as_millis()
            )),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct FakeTarget {
        host: &'static str,
        runtime: Runtime,
        kind: TargetKind,
        caps: Vec<DeployCapability>,
        endpoint: &'static str,
    }

    #[async_trait::async_trait]
    impl DeployTarget for FakeTarget {
        fn host(&self) -> &str {
            self.host
        }
        fn runtime(&self) -> Runtime {
            self.runtime
        }
        fn kind(&self) -> TargetKind {
            self.kind
        }
        fn capabilities(&self) -> Vec<DeployCapability> {
            self.caps.clone()
        }
        fn endpoint(&self) -> String {
            self.endpoint.to_owned()
        }
    }

    fn fake(
        host: &'static str,
        kind: TargetKind,
        caps: &[DeployCapability],
    ) -> Arc<dyn DeployTarget> {
        Arc::new(FakeTarget {
            host,
            runtime: Runtime::Docker,
            kind,
            caps: caps.to_vec(),
            endpoint: "",
        })
    }

    fn member(host: &str, aliases: &[&str], is_local: bool) -> MemberNames {
        MemberNames {
            host: host.into(),
            aliases: aliases.iter().map(ToString::to_string).collect(),
            is_local,
        }
    }

    #[test]
    fn resolve_member_prefers_exact_names_and_refuses_ambiguity() {
        let fleet = [
            member("node-11.lan", &["media.example.com"], false),
            member("node-11", &[], false),
            member("node-12", &[], true),
        ];
        assert_eq!(resolve_member("node-11.", &fleet).unwrap(), Some(1));
        assert_eq!(resolve_member("node-11.lan", &fleet).unwrap(), Some(0));
        assert_eq!(resolve_member("media", &fleet).unwrap(), Some(0));
        assert_eq!(resolve_member("localhost", &fleet).unwrap(), Some(2));
        assert_eq!(resolve_member("node-12.lan", &fleet).unwrap(), Some(2));
        assert_eq!(resolve_member("node-16", &fleet).unwrap(), None);
        let twins = [
            member("node-11.a.lan", &[], false),
            member("node-11.b.lan", &[], false),
        ];
        assert!(resolve_member("node-11", &twins).is_err());
        assert_eq!(
            resolve_member("10.0.0.15", &[member("10.0.0.16", &[], false)]).unwrap(),
            None
        );
    }

    #[test]
    fn an_unverified_bind_warning_reaches_the_deploy_detail() {
        assert_eq!(with_warning(None, "w"), "warning: w");
        assert_eq!(
            with_warning(Some("started".into()), "w"),
            "started; warning: w"
        );
    }

    fn two_docker_targets() -> Vec<(utils::id::Id, Arc<dyn DeployTarget>)> {
        let all: Vec<Arc<dyn DeployTarget>> = vec![
            fake("node-a", TargetKind::Cli, &[DeployCapability::Launch]),
            fake("node-a", TargetKind::Dockge, &[DeployCapability::Launch]),
            fake("node-b", TargetKind::Cli, &[DeployCapability::Stop]),
        ];
        all.into_iter()
            .map(|t| (utils::id::Id::mint(), t))
            .collect()
    }

    #[test]
    fn explicit_target_id_selects_exactly_that_target() {
        let all = two_docker_targets();
        let want = all[1].0.to_string();
        let got = select_deploy_target(all.clone(), Some(&want), "", Runtime::Docker).unwrap();
        assert_eq!(got.kind(), TargetKind::Dockge);
        let got =
            select_deploy_target(all.clone(), Some(&want), "NODE-A.", Runtime::Docker).unwrap();
        assert_eq!(got.kind(), TargetKind::Dockge);
        let err = select_deploy_target(all, Some(&want), "node-b", Runtime::Docker)
            .err()
            .expect("host mismatch")
            .to_string();
        assert!(err.contains("node-a"), "{err}");
    }

    #[test]
    fn explicit_target_without_launch_or_runtime_is_rejected() {
        let all = two_docker_targets();
        let no_launch = all[2].0.to_string();
        assert!(
            select_deploy_target(all.clone(), Some(&no_launch), "node-b", Runtime::Docker).is_err()
        );
        let ok = all[0].0.to_string();
        assert!(select_deploy_target(all, Some(&ok), "node-a", Runtime::Lxc).is_err());
    }

    #[test]
    fn unknown_or_malformed_target_id_is_rejected() {
        let unknown = "0b6f2c1e-3d4a-7f5b-8c9d-0e1f2a3b4c5d".to_owned();
        assert!(
            select_deploy_target(
                two_docker_targets(),
                Some(&unknown),
                "node-a",
                Runtime::Docker
            )
            .is_err()
        );
        assert!(
            select_deploy_target(
                two_docker_targets(),
                Some("nope"),
                "node-a",
                Runtime::Docker
            )
            .is_err()
        );
    }

    #[test]
    fn blank_target_id_fails_to_parse() {
        let parsed: Result<ServiceCreateArgs, _> =
            serde_json::from_value(serde_json::json!({ "targetId": "" }));
        assert!(parsed.is_err());
    }

    #[test]
    fn blank_target_id_is_invalid() {
        for blank in ["", "  "] {
            let err =
                select_deploy_target(two_docker_targets(), Some(blank), "node-a", Runtime::Docker)
                    .err()
                    .expect("blank rejected")
                    .to_string();
            assert!(err.contains("blank"), "{err}");
        }
    }

    #[test]
    fn omitted_target_id_defaults_only_when_unambiguous() {
        let all = two_docker_targets();
        let ids: Vec<String> = all[..2].iter().map(|(u, _)| u.to_string()).collect();
        let err = select_deploy_target(all, None, "node-a", Runtime::Docker)
            .err()
            .expect("ambiguous")
            .to_string();
        for id in &ids {
            assert!(err.contains(id), "{err}");
        }

        let t = fake("node-a", TargetKind::Cli, &[DeployCapability::Launch]);
        let single = vec![(utils::id::Id::mint(), t)];
        let got = select_deploy_target(single, None, "node-a", Runtime::Docker).unwrap();
        assert_eq!(got.kind(), TargetKind::Cli);

        assert!(
            select_deploy_target(two_docker_targets(), None, "node-b", Runtime::Docker).is_err()
        );
    }

    fn sample_args() -> EndpointArgs {
        EndpointArgs {
            service: "audiobookshelf".into(),
            instance: "main".into(),
            routes: vec!["lan_v4:http://host:13378".into()],
            host: "node-a".into(),
            runtime: Some("docker".into()),
            method: Some("tar".into()),
            token: "secret".into(),
        }
    }

    #[test]
    fn args_yield_routes_and_the_two_reads_derived_from_them() {
        let args = sample_args();
        let routes = args.reach().expect("routes build");
        assert_eq!(args.instance, "main");
        assert_eq!(routes.primary_url(), "http://host:13378");
        assert_eq!(routes.publish_port(0), 13378);
        assert_eq!(args.runtime(), Some(Runtime::Docker));
        assert_eq!(args.method.as_deref(), Some("tar"));
    }

    #[test]
    fn runtime_is_none_when_absent_or_unparseable() {
        let mut args = sample_args();
        args.runtime = None;
        assert!(args.runtime().is_none());

        args.runtime = Some("bogus".into());
        assert!(args.runtime().is_none());
    }

    #[test]
    fn runtime_variants_parse() {
        for (s, want) in [
            ("docker", Runtime::Docker),
            ("podman", Runtime::Podman),
            ("lxc", Runtime::Lxc),
            ("vm", Runtime::Vm),
        ] {
            let mut args = sample_args();
            args.runtime = Some(s.into());
            assert_eq!(args.runtime(), Some(want), "runtime {s}");
        }
    }

    #[test]
    fn backend_for_unknown_errors() {
        let Err(err) = backend_for("does-not-exist") else {
            panic!("expected error for unknown backend");
        };
        assert!(err.to_string().contains("does-not-exist"), "got: {err}");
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
    fn create_args_default_action_is_none() {
        let args: ServiceCreateArgs =
            serde_json::from_str(r#"{"endpoint":{"service":"svc","instance":"i"}}"#).unwrap();
        assert!(args.action.is_none());
        assert_eq!(args.endpoint.service, "svc");
        assert!(!args.loopback_publish);
    }

    #[test]
    fn create_args_take_an_explicit_loopback_publish_opt_in() {
        let args: ServiceCreateArgs = serde_json::from_str(
            r#"{"endpoint":{"service":"svc","instance":"i"},"loopbackPublish":true}"#,
        )
        .unwrap();
        assert!(args.loopback_publish);
    }

    #[test]
    fn health_args_default_to_fleet_wide() {
        let args: ServiceHealthArgs = serde_json::from_str(r"{}").unwrap();
        assert!(args.service.is_none());
        assert!(args.routes.is_empty());
        assert!(args.timeout_ms.is_none());
    }

    #[test]
    fn health_output_serializes_and_hides_empty_errors() {
        let out = ServiceHealthOutput {
            services: vec![ServiceHealthRow {
                provider: "abs".into(),
                instance: Some("main".into()),
                health: contract::health::Health::Healthy,
                detail: None,
                remedies: Vec::new(),
            }],
            errors: vec![],
        };
        let v = serde_json::to_value(&out).unwrap();
        assert_eq!(v["services"][0]["provider"], "abs");
        assert_eq!(v["services"][0]["health"], "healthy");
        assert!(v.get("errors").is_none(), "empty errors must be skipped");
        assert!(
            v["services"][0].get("detail").is_none(),
            "absent detail must be skipped"
        );
    }

    #[serial_test::serial(service_registry)]
    #[test]
    fn health_output_round_trips_empty_services_and_errors() {
        let out = ServiceHealthOutput {
            services: vec![],
            errors: vec![],
        };
        let json = serde_json::to_string(&out).unwrap();
        let back: ServiceHealthOutput =
            serde_json::from_str(&json).expect("empty output must round-trip");
        assert!(back.services.is_empty());
        assert!(back.errors.is_empty());
        let back: ServiceHealthOutput = serde_json::from_str("{}").unwrap();
        assert!(back.services.is_empty());
        assert!(back.errors.is_empty());
    }

    struct FakeBackend {
        name: &'static str,
        outcome: Outcome,
    }
    enum Outcome {
        Healthy,
        Unhealthy,
        Error,
        Hang,
    }
    impl service::ServiceBackend for FakeBackend {
        fn provider(&self) -> &str {
            self.name
        }
        fn runtimes(&self) -> Vec<Runtime> {
            vec![]
        }
        fn default_port(&self) -> u16 {
            0
        }
        fn status<'a>(
            &'a self,
            _instance: &'a str,
            _routes: &'a Routes,
        ) -> service::BoxFuture<'a, Result<ServiceStatus, service::ServiceError>> {
            Box::pin(async move {
                match self.outcome {
                    Outcome::Healthy => Ok(ServiceStatus {
                        healthy: true,
                        detail: "up".into(),
                        ..Default::default()
                    }),
                    Outcome::Unhealthy => Ok(ServiceStatus {
                        healthy: false,
                        ..Default::default()
                    }),
                    Outcome::Error => Err(service::ServiceError::Transport("boom".into())),
                    Outcome::Hang => {
                        tokio::time::sleep(std::time::Duration::from_mins(1)).await;
                        Ok(ServiceStatus::default())
                    }
                }
            })
        }
    }

    fn probe_now(outcome: Outcome) -> (contract::health::Health, Option<String>, Option<String>) {
        let backend = Arc::new(FakeBackend {
            name: "fake",
            outcome,
        });
        tokio::runtime::Runtime::new().unwrap().block_on(probe(
            backend,
            "main".to_owned(),
            Routes::new(),
            std::time::Duration::from_millis(200),
        ))
    }

    #[test]
    fn probe_maps_healthy_to_healthy_with_detail() {
        let (health, detail, error) = probe_now(Outcome::Healthy);
        assert_eq!(health, contract::health::Health::Healthy);
        assert_eq!(detail.as_deref(), Some("up"));
        assert!(error.is_none());
    }

    #[test]
    fn probe_maps_unhealthy_to_unhealthy() {
        let (health, detail, error) = probe_now(Outcome::Unhealthy);
        assert_eq!(health, contract::health::Health::Unhealthy);
        assert!(detail.is_none());
        assert!(error.is_none());
    }

    #[test]
    fn probe_error_maps_to_unknown_and_records() {
        let (health, _detail, error) = probe_now(Outcome::Error);
        assert_eq!(health, contract::health::Health::Unknown);
        assert!(error.unwrap().contains("boom"));
    }

    #[test]
    fn probe_timeout_maps_to_unknown_and_records() {
        let (health, _detail, error) = probe_now(Outcome::Hang);
        assert_eq!(health, contract::health::Health::Unknown);
        assert!(error.unwrap().contains("timed out"));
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
