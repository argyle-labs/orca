#![cfg(all(feature = "tools", feature = "endpoints"))]

use crate::abi::{BackendDef, TableDef};
use crate::serve::{BackendDispatch, PluginSpec, serve};
use utils::json::JsonRpcValue;

type Dispatcher = Box<dyn Fn(&str, JsonRpcValue) -> Option<Result<JsonRpcValue, JsonRpcValue>>>;

pub struct PluginServer {
    name: String,
    version: String,
    prefixes: Vec<String>,
    defs: Vec<BackendDef>,
    dispatchers: Vec<Dispatcher>,
    schema_json: String,
    instance_config: Option<String>,
    tool_calls: Vec<String>,
    invalid: Vec<String>,
}

impl std::fmt::Debug for PluginServer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PluginServer")
            .field("name", &self.name)
            .field("version", &self.version)
            .field("prefixes", &self.prefixes)
            .field("dispatchers", &self.dispatchers.len())
            .field("invalid", &self.invalid)
            .finish_non_exhaustive()
    }
}

fn with_tool_calls(mut defs: Vec<BackendDef>, tool_calls: &[String]) -> Vec<BackendDef> {
    for def in &mut defs {
        def.tool_calls = tool_calls.to_vec();
    }
    defs
}

fn is_namespace_prefix(prefix: &str) -> bool {
    prefix.strip_suffix('.').is_some_and(|names| {
        names.split('.').all(|name| {
            !name.is_empty()
                && name
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-')
        })
    })
}

const VERSION_SUFFIX: &str = env!("ORCA_PLUGIN_VERSION_SUFFIX");

#[macro_export]
macro_rules! plugin_version {
    () => {
        $crate::plugin::stamped_version(env!("CARGO_PKG_VERSION"))
    };
}

#[must_use]
pub fn stamped_version(package_version: &str) -> String {
    format!("{package_version}{VERSION_SUFFIX}")
}

fn with_instance_config(
    plugin: &str,
    schema_json: String,
    instance_config: Option<String>,
) -> anyhow::Result<String> {
    let Some(instance_config) = instance_config else {
        return Ok(schema_json);
    };
    let declared: Option<crate::abi::SchemaDecl> = serde_json::from_str(&schema_json)?;
    let mut decl = declared.unwrap_or_else(|| crate::abi::SchemaDecl {
        namespace: plugin.to_owned(),
        tables: Vec::new(),
        instance_config: None,
    });
    decl.instance_config = Some(instance_config);
    Ok(serde_json::to_string(&decl)?)
}

impl PluginServer {
    pub fn named(name: impl Into<String>, version: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            version: version.into(),
            prefixes: Vec::new(),
            defs: Vec::new(),
            dispatchers: Vec::new(),
            schema_json: crate::backend_def::EMPTY_SCHEMAS.to_owned(),
            instance_config: None,
            tool_calls: Vec::new(),
            invalid: Vec::new(),
        }
    }

    #[must_use]
    pub fn tools<I, S>(mut self, prefixes: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        for prefix in prefixes.into_iter().map(Into::into) {
            if is_namespace_prefix(&prefix) {
                self.prefixes.push(prefix);
            } else {
                self.invalid.push(format!(
                    "plugin `{}`: tool prefix {prefix:?} must be [a-z0-9_-] names each ending in \".\" (e.g. \"sonarr.\")",
                    self.name
                ));
            }
        }
        self
    }

    #[must_use]
    pub fn schemas(mut self, namespace: &str, tables: Vec<TableDef>) -> Self {
        self.schema_json = crate::backend_def::schemas_json(namespace, tables);
        self
    }

    #[must_use]
    pub fn instance_config<T: crate::instances::InstanceConfig>(mut self) -> Self {
        match serde_json::to_string(&schemars::schema_for!(T)) {
            Ok(schema) => self.instance_config = Some(schema),
            Err(e) => self.invalid.push(format!("instance config schema: {e}")),
        }
        self
    }

    #[must_use]
    pub fn schema_json(mut self, schema_json: impl Into<String>) -> Self {
        self.schema_json = schema_json.into();
        self
    }

    #[must_use]
    pub fn service<B: crate::service::ServiceBackend + 'static>(mut self, backend: B) -> Self {
        let prefix = format!("service.__backend.{}", backend.provider());
        self.defs
            .push(crate::backend_def::service_backend_def(&backend, &prefix));
        self.dispatchers
            .push(Box::new(move |tool: &str, args: JsonRpcValue| {
                let op = tool
                    .strip_prefix(&prefix)
                    .and_then(|r| r.strip_prefix('.'))?;
                Some(crate::reactor::block_on(crate::service::dispatch_op(
                    &backend, op, args,
                )))
            }));
        self
    }

    #[must_use]
    pub fn storage<B: crate::storage::StorageBackend + 'static>(mut self, backend: B) -> Self {
        let prefix = format!("storage.__backend.{}", backend.name());
        self.defs
            .push(crate::backend_def::storage_backend_def(&backend, &prefix));
        self.dispatchers
            .push(Box::new(move |tool: &str, args: JsonRpcValue| {
                let op = tool
                    .strip_prefix(&prefix)
                    .and_then(|r| r.strip_prefix('.'))?;
                Some(crate::reactor::block_on(crate::storage::dispatch_op(
                    &backend, op, args,
                )))
            }));
        self
    }

    #[must_use]
    pub fn media<B: crate::media::MediaBackend + 'static>(mut self, backend: B) -> Self {
        let prefix = format!(
            "media.__backend.{}.{}",
            backend.name(),
            backend.media_type().as_str()
        );
        self.defs
            .push(crate::backend_def::media_backend_def(&backend, &prefix));
        self.dispatchers
            .push(Box::new(move |tool: &str, args: JsonRpcValue| {
                let op = tool
                    .strip_prefix(&prefix)
                    .and_then(|r| r.strip_prefix('.'))?;
                Some(crate::reactor::block_on(crate::media::dispatch_op(
                    &backend, op, args,
                )))
            }));
        self
    }

    #[must_use]
    pub fn unit<P: contract::unit::UnitProvider + 'static>(mut self, provider: P) -> Self {
        let prefix = format!("unit.__backend.{}", provider.name());
        self.defs
            .push(crate::backend_def::unit_backend_def(&provider, &prefix));
        self.dispatchers
            .push(Box::new(move |tool: &str, args: JsonRpcValue| {
                let op = tool
                    .strip_prefix(&prefix)
                    .and_then(|r| r.strip_prefix('.'))?;
                Some(crate::reactor::block_on(contract::unit::dispatch_op(
                    &provider, op, args,
                )))
            }));
        self
    }

    #[must_use]
    pub fn replication<P>(mut self, provider: P) -> Self
    where
        P: crate::storage::replication_status::ReplicationStatusProvider + 'static,
    {
        let prefix = format!("replication.__backend.{}", provider.name());
        self.defs.push(crate::backend_def::replication_backend_def(
            provider.name(),
            &prefix,
        ));
        self.dispatchers
            .push(Box::new(move |tool: &str, args: JsonRpcValue| {
                let op = tool
                    .strip_prefix(&prefix)
                    .and_then(|r| r.strip_prefix('.'))?;
                Some(crate::reactor::block_on(
                    crate::storage::replication_status::dispatch_op(&provider, op, args),
                ))
            }));
        self
    }

    #[must_use]
    pub fn mount_table<P>(mut self, provider: P) -> Self
    where
        P: crate::storage::mount_table::MountTableProvider + 'static,
    {
        let prefix = format!("mount_table.__backend.{}", provider.name());
        self.defs.push(crate::backend_def::mount_table_backend_def(
            provider.name(),
            &prefix,
        ));
        self.dispatchers
            .push(Box::new(move |tool: &str, args: JsonRpcValue| {
                let op = tool
                    .strip_prefix(&prefix)
                    .and_then(|r| r.strip_prefix('.'))?;
                Some(crate::storage::mount_table::dispatch_op(
                    &provider, op, args,
                ))
            }));
        self
    }

    #[must_use]
    pub fn topology<C>(mut self, collector: C) -> Self
    where
        C: contract::topology::TopologyCollector + 'static,
    {
        let prefix = format!("topology.__backend.{}", collector.name());
        self.defs.push(crate::backend_def::topology_backend_def(
            collector.name(),
            &prefix,
        ));
        self.dispatchers
            .push(Box::new(move |tool: &str, args: JsonRpcValue| {
                let op = tool
                    .strip_prefix(&prefix)
                    .and_then(|r| r.strip_prefix('.'))?;
                Some(crate::reactor::block_on(contract::topology::dispatch_op(
                    &collector, op, args,
                )))
            }));
        self
    }

    #[cfg(feature = "containers")]
    #[must_use]
    pub fn container_runtime<A: crate::containers::RuntimeAdapter + 'static>(
        mut self,
        adapter: A,
    ) -> Self {
        let kind = adapter.kind().as_str();
        let prefix = format!("container_runtime.__backend.{kind}");
        let capabilities = [
            (
                adapter.wedge_recoverer().is_some(),
                crate::containers::CAP_WEDGE_RECOVER,
            ),
            (
                adapter.supports_engine_log_policy(),
                crate::containers::CAP_ENGINE_LOG_POLICY,
            ),
            (
                adapter.supports_container_recreate(),
                crate::containers::CAP_CONTAINER_RECREATE,
            ),
        ]
        .into_iter()
        .filter(|(supported, _)| *supported)
        .map(|(_, cap)| cap.to_owned())
        .collect();
        self.defs.push(BackendDef {
            domain: "container_runtime".to_owned(),
            name: kind.to_owned(),
            kind: kind.to_owned(),
            invoke_prefix: prefix.clone(),
            capabilities,
            ..Default::default()
        });
        self.dispatchers
            .push(Box::new(move |tool: &str, args: JsonRpcValue| {
                let op = tool
                    .strip_prefix(&prefix)
                    .and_then(|r| r.strip_prefix('.'))?;
                Some(crate::reactor::block_on(crate::containers::dispatch_op(
                    &adapter, op, args,
                )))
            }));
        self
    }

    #[must_use]
    pub fn deploy_target<T: crate::deploy_target::DeployTarget + 'static>(
        mut self,
        target: T,
    ) -> Self {
        let prefix = format!("deploy_target.__backend.{}", target.host());
        self.defs
            .push(crate::backend_def::deploy_backend_def(&target, &prefix));
        self.dispatchers
            .push(Box::new(move |tool: &str, args: JsonRpcValue| {
                let op = tool
                    .strip_prefix(&prefix)
                    .and_then(|r| r.strip_prefix('.'))?;
                Some(crate::reactor::block_on(crate::deploy_target::dispatch_op(
                    &target, op, args,
                )))
            }));
        self
    }

    #[must_use]
    pub fn subprocess_env<P: contract::subprocess_env::EnvProvider + 'static>(
        mut self,
        provider: P,
    ) -> Self {
        let prefix = format!("subprocess_env.__backend.{}", provider.name());
        self.defs.push(BackendDef {
            domain: "subprocess_env".to_owned(),
            name: provider.name().to_owned(),
            invoke_prefix: prefix.clone(),
            ..Default::default()
        });
        self.dispatchers
            .push(Box::new(move |tool: &str, args: JsonRpcValue| {
                let op = tool
                    .strip_prefix(&prefix)
                    .and_then(|r| r.strip_prefix('.'))?;
                Some(contract::subprocess_env::dispatch_op(&provider, op, args))
            }));
        self
    }

    #[must_use]
    pub fn secrets<P: contract::secrets_backend::SecretsBackend + 'static>(
        mut self,
        provider: P,
    ) -> Self {
        let prefix = format!("secrets_backend.__backend.{}", provider.name());
        self.defs.push(crate::backend_def::secrets_backend_def(
            provider.name(),
            &prefix,
        ));
        self.dispatchers
            .push(Box::new(move |tool: &str, args: JsonRpcValue| {
                let op = tool
                    .strip_prefix(&prefix)
                    .and_then(|r| r.strip_prefix('.'))?;
                Some(crate::reactor::block_on(
                    contract::secrets_backend::dispatch_op(&provider, op, args),
                ))
            }));
        self
    }

    #[must_use]
    pub fn ups<P: contract::ups::UpsProvider + 'static>(mut self, provider: P) -> Self {
        let prefix = format!("ups.__backend.{}", provider.name());
        self.defs.push(BackendDef {
            domain: "ups".to_owned(),
            name: provider.name().to_owned(),
            invoke_prefix: prefix.clone(),
            ..Default::default()
        });
        self.dispatchers
            .push(Box::new(move |tool: &str, args: JsonRpcValue| {
                let op = tool
                    .strip_prefix(&prefix)
                    .and_then(|r| r.strip_prefix('.'))?;
                Some(crate::reactor::block_on(contract::ups::dispatch_op(
                    &provider, op, args,
                )))
            }));
        self
    }

    #[must_use]
    pub fn app_logs<P: contract::app_logs::AppLogProvider + 'static>(
        mut self,
        provider: P,
    ) -> Self {
        let prefix = format!("app_logs.__backend.{}", provider.name());
        self.defs.push(BackendDef {
            domain: "app_logs".to_owned(),
            name: provider.name().to_owned(),
            invoke_prefix: prefix.clone(),
            ..Default::default()
        });
        self.dispatchers
            .push(Box::new(move |tool: &str, args: JsonRpcValue| {
                let op = tool
                    .strip_prefix(&prefix)
                    .and_then(|r| r.strip_prefix('.'))?;
                Some(crate::reactor::block_on(contract::app_logs::dispatch_op(
                    &provider, op, args,
                )))
            }));
        self
    }

    #[must_use]
    pub fn template_kind<P: contract::template_kind::TemplateKindProvider + 'static>(
        mut self,
        provider: P,
    ) -> Self {
        let prefix = format!("template_kind.__backend.{}", provider.name());
        self.defs.push(BackendDef {
            domain: "template_kind".to_owned(),
            name: provider.name().to_owned(),
            invoke_prefix: prefix.clone(),
            ..Default::default()
        });
        self.dispatchers
            .push(Box::new(move |tool: &str, args: JsonRpcValue| {
                let op = tool
                    .strip_prefix(&prefix)
                    .and_then(|r| r.strip_prefix('.'))?;
                Some(crate::reactor::block_on(
                    contract::template_kind::dispatch_op(&provider, op, args),
                ))
            }));
        self
    }

    #[must_use]
    pub fn account<P: contract::account::AccountProvider + 'static>(mut self, provider: P) -> Self {
        let prefix = format!("account.__backend.{}", provider.name());
        self.defs.push(BackendDef {
            domain: "account".to_owned(),
            name: provider.name().to_owned(),
            invoke_prefix: prefix.clone(),
            ..Default::default()
        });
        self.dispatchers
            .push(Box::new(move |tool: &str, args: JsonRpcValue| {
                let op = tool
                    .strip_prefix(&prefix)
                    .and_then(|r| r.strip_prefix('.'))?;
                Some(crate::reactor::block_on(contract::account::dispatch_op(
                    &provider, op, args,
                )))
            }));
        self
    }

    #[must_use]
    pub fn tunnel<P: contract::tunnel::TunnelProvider + 'static>(mut self, provider: P) -> Self {
        let def = crate::backend_def::tunnel_backend_def(provider.name());
        let prefix = def.invoke_prefix.clone();
        self.defs.push(def);
        self.dispatchers
            .push(Box::new(move |tool: &str, args: JsonRpcValue| {
                let op = tool
                    .strip_prefix(&prefix)
                    .and_then(|r| r.strip_prefix('.'))?;
                Some(crate::reactor::block_on(contract::tunnel::dispatch_op(
                    &provider, op, args,
                )))
            }));
        self
    }

    #[must_use]
    pub fn vpn<P: contract::vpn::VpnProvider + 'static>(mut self, provider: P) -> Self {
        let def = crate::backend_def::vpn_backend_def(provider.name());
        let prefix = def.invoke_prefix.clone();
        self.defs.push(def);
        self.dispatchers
            .push(Box::new(move |tool: &str, args: JsonRpcValue| {
                let op = tool
                    .strip_prefix(&prefix)
                    .and_then(|r| r.strip_prefix('.'))?;
                Some(crate::reactor::block_on(contract::vpn::dispatch_op(
                    &provider, op, args,
                )))
            }));
        self
    }

    #[must_use]
    pub fn route_realizer<R: contract::route::RouteRealizer + 'static>(self, realizer: R) -> Self {
        let mut def =
            crate::backend_def::provider_backend_def(contract::route::DOMAIN, realizer.name());
        def.capabilities = realizer.kinds();
        self.facet(def, move |op, args| {
            crate::reactor::block_on(contract::route::dispatch_op(&realizer, op, args))
        })
    }

    #[must_use]
    pub fn dns_provider<P: contract::dns::DnsProvider + 'static>(self, provider: P) -> Self {
        let def = crate::backend_def::provider_backend_def(contract::dns::DOMAIN, provider.name());
        self.facet(def, move |op, args| {
            crate::reactor::block_on(contract::dns::dispatch_op(&provider, op, args))
        })
    }

    #[must_use]
    pub fn proxy_backend<B: contract::proxy::ProxyBackend + 'static>(self, backend: B) -> Self {
        let def = crate::backend_def::provider_backend_def(contract::proxy::DOMAIN, backend.name());
        self.facet(def, move |op, args| {
            crate::reactor::block_on(contract::proxy::dispatch_op(&backend, op, args))
        })
    }

    #[must_use]
    pub fn cert_provider<P: contract::cert::CertProvider + 'static>(self, provider: P) -> Self {
        let def = crate::backend_def::provider_backend_def(contract::cert::DOMAIN, provider.name());
        self.facet(def, move |op, args| {
            crate::reactor::block_on(contract::cert::dispatch_op(&provider, op, args))
        })
    }

    #[must_use]
    pub fn network_provider<P: contract::network::NetworkProvider + 'static>(
        self,
        provider: P,
    ) -> Self {
        self.provider_facet(contract::network::NETWORK_DOMAIN, provider)
    }

    #[must_use]
    pub fn rule_provider<P: contract::network::RuleProvider + 'static>(self, provider: P) -> Self {
        self.provider_facet(contract::network::RULE_DOMAIN, provider)
    }

    #[must_use]
    pub fn device_provider<
        P: contract::network::ItemProvider<
                Item = contract::device::DeviceReport,
                Write = contract::device::DeviceReport,
            > + 'static,
    >(
        self,
        provider: P,
    ) -> Self {
        self.provider_facet(contract::device::DEVICE_DOMAIN, provider)
    }

    #[must_use]
    pub fn automation_provider<
        P: contract::network::ItemProvider<
                Item = contract::automation::Automation,
                Write = contract::automation::Automation,
            > + 'static,
    >(
        self,
        provider: P,
    ) -> Self {
        self.provider_facet(contract::automation::AUTOMATION_DOMAIN, provider)
    }

    #[must_use]
    pub fn area_provider<
        P: contract::network::ItemProvider<
                Item = contract::area::Area,
                Write = contract::area::Area,
            > + 'static,
    >(
        self,
        provider: P,
    ) -> Self {
        self.provider_facet(contract::area::AREA_DOMAIN, provider)
    }

    #[must_use]
    pub fn provider_facet<S: contract::network::ItemProvider + 'static>(
        self,
        domain: &str,
        seam: S,
    ) -> Self {
        let def = crate::backend_def::provider_backend_def(domain, seam.name());
        self.facet(def, move |op, args| {
            crate::reactor::block_on(contract::network::dispatch_op(&seam, op, args))
        })
    }

    fn facet(
        mut self,
        def: BackendDef,
        dispatch: impl Fn(&str, JsonRpcValue) -> Result<JsonRpcValue, JsonRpcValue> + 'static,
    ) -> Self {
        let prefix = def.invoke_prefix.clone();
        self.defs.push(def);
        self.dispatchers
            .push(Box::new(move |tool: &str, args: JsonRpcValue| {
                let op = tool
                    .strip_prefix(&prefix)
                    .and_then(|r| r.strip_prefix('.'))?;
                Some(dispatch(op, args))
            }));
        self
    }

    #[must_use]
    pub fn security<S: contract::security::SecurityScanner + 'static>(
        mut self,
        scanner: S,
    ) -> Self {
        let name = format!("{}/{}", self.name, scanner.name());
        if self
            .defs
            .iter()
            .any(|d| d.domain == "security" && d.name == name)
        {
            self.invalid
                .push(format!("duplicate security scanner '{name}'"));
            return self;
        }
        let prefix = format!("security.__backend.{name}");
        self.defs.push(BackendDef {
            domain: "security".to_owned(),
            name,
            invoke_prefix: prefix.clone(),
            ..Default::default()
        });
        self.dispatchers
            .push(Box::new(move |tool: &str, args: JsonRpcValue| {
                let op = tool
                    .strip_prefix(&prefix)
                    .and_then(|r| r.strip_prefix('.'))
                    .filter(|op| !op.contains('.'))?;
                Some(crate::reactor::block_on(contract::security::dispatch_op(
                    &scanner, op, args,
                )))
            }));
        self
    }

    #[must_use]
    pub fn release_host<H: contract::release_host::ReleaseHost + 'static>(
        mut self,
        host: H,
    ) -> Self {
        let prefix = format!("release_host.__backend.{}", host.name());
        self.defs.push(BackendDef {
            domain: "release_host".to_owned(),
            name: host.name().to_owned(),
            invoke_prefix: prefix.clone(),
            ..Default::default()
        });
        self.dispatchers
            .push(Box::new(move |tool: &str, args: JsonRpcValue| {
                let op = tool
                    .strip_prefix(&prefix)
                    .and_then(|r| r.strip_prefix('.'))?;
                Some(crate::reactor::block_on(
                    contract::release_host::dispatch_op(&host, op, args),
                ))
            }));
        self
    }

    #[must_use]
    pub fn change_host<H: contract::change_host::ChangeHost + 'static>(mut self, host: H) -> Self {
        let prefix = format!("change_host.__backend.{}", host.name());
        self.defs.push(BackendDef {
            domain: "change_host".to_owned(),
            name: host.name().to_owned(),
            invoke_prefix: prefix.clone(),
            ..Default::default()
        });
        self.dispatchers
            .push(Box::new(move |tool: &str, args: JsonRpcValue| {
                let op = tool.strip_prefix(&prefix)?.strip_prefix('.')?;
                Some(crate::reactor::block_on(
                    contract::change_host::dispatch_op(&host, op, args),
                ))
            }));
        self
    }

    #[must_use]
    pub fn forge<H: contract::forge::ForgeHost + 'static>(self, host: H) -> Self {
        let name = host.name().to_owned();
        let prefix = format!("forge.__backend.{name}");
        let def = BackendDef {
            domain: "forge".to_owned(),
            name,
            invoke_prefix: prefix.clone(),
            ..Default::default()
        };
        self.backend(
            def,
            Box::new(move |tool: &str, args: JsonRpcValue| {
                let op = tool.strip_prefix(&prefix)?.strip_prefix('.')?;
                Some(crate::reactor::block_on(contract::forge::dispatch_op(
                    &host, op, args,
                )))
            }),
        )
    }

    #[must_use]
    pub fn agent_host<H: contract::agent_host::AgentHost + 'static>(self, host: H) -> Self {
        let name = host.name().to_owned();
        let prefix = format!("agent_host.__backend.{name}");
        let def = BackendDef {
            domain: "agent_host".to_owned(),
            name,
            invoke_prefix: prefix.clone(),
            ..Default::default()
        };
        self.backend(
            def,
            Box::new(move |tool: &str, args: JsonRpcValue| {
                let op = tool.strip_prefix(&prefix)?.strip_prefix('.')?;
                Some(crate::reactor::block_on(contract::agent_host::dispatch_op(
                    &host, op, args,
                )))
            }),
        )
    }

    #[must_use]
    pub fn model_backend<B: contract::model_backend::ModelBackendProvider + 'static>(
        self,
        backend: B,
    ) -> Self {
        let name = backend.name().to_owned();
        let prefix = format!("model_backend.__backend.{name}");
        let def = BackendDef {
            domain: "model_backend".to_owned(),
            name,
            invoke_prefix: prefix.clone(),
            ..Default::default()
        };
        self.backend(
            def,
            Box::new(move |tool: &str, args: JsonRpcValue| {
                let op = tool.strip_prefix(&prefix)?.strip_prefix('.')?;
                Some(crate::reactor::block_on(
                    contract::model_backend::dispatch_op(&backend, op, args),
                ))
            }),
        )
    }

    #[must_use]
    pub fn host_reclaim<P: contract::host_reclaim::HostReclaimProvider + 'static>(
        self,
        provider: P,
    ) -> Self {
        let name = provider.name().to_owned();
        let prefix = format!("host_reclaim.__backend.{name}");
        let def = BackendDef {
            domain: "host_reclaim".to_owned(),
            name,
            invoke_prefix: prefix.clone(),
            ..Default::default()
        };
        self.backend(
            def,
            Box::new(move |tool: &str, args: JsonRpcValue| {
                let op = tool.strip_prefix(&prefix)?.strip_prefix('.')?;
                Some(crate::reactor::block_on(
                    contract::host_reclaim::dispatch_op(&provider, op, args),
                ))
            }),
        )
    }

    #[must_use]
    pub fn runner_host<H: contract::runner_host::RunnerHost + 'static>(mut self, host: H) -> Self {
        let prefix = format!("runner_host.__backend.{}", host.name());
        self.defs.push(BackendDef {
            domain: "runner_host".to_owned(),
            name: host.name().to_owned(),
            invoke_prefix: prefix.clone(),
            ..Default::default()
        });
        self.dispatchers
            .push(Box::new(move |tool: &str, args: JsonRpcValue| {
                let op = tool.strip_prefix(&prefix)?.strip_prefix('.')?;
                Some(crate::reactor::block_on(
                    contract::runner_host::dispatch_op(&host, op, args),
                ))
            }));
        self
    }

    #[must_use]
    pub fn diagnostics<P: contract::diagnostics::DiagnosticsProvider + 'static>(
        mut self,
        provider: P,
    ) -> Self {
        let prefix = format!("diagnostics.__backend.{}", provider.name());
        self.defs.push(BackendDef {
            domain: "diagnostics".to_owned(),
            name: provider.name().to_owned(),
            invoke_prefix: prefix.clone(),
            ..Default::default()
        });
        self.dispatchers
            .push(Box::new(move |tool: &str, args: JsonRpcValue| {
                let op = tool
                    .strip_prefix(&prefix)
                    .and_then(|r| r.strip_prefix('.'))?;
                Some(crate::reactor::block_on(
                    contract::diagnostics::dispatch_op(&provider, op, args),
                ))
            }));
        self
    }

    #[must_use]
    pub fn guest_exec<P: contract::guest_exec::GuestExec + 'static>(mut self, provider: P) -> Self {
        let prefix = format!("guest_exec.__backend.{}", provider.name());
        self.defs.push(BackendDef {
            domain: "guest_exec".to_owned(),
            name: provider.name().to_owned(),
            invoke_prefix: prefix.clone(),
            ..Default::default()
        });
        self.dispatchers
            .push(Box::new(move |tool: &str, args: JsonRpcValue| {
                let op = tool
                    .strip_prefix(&prefix)
                    .and_then(|r| r.strip_prefix('.'))?;
                Some(crate::reactor::block_on(contract::guest_exec::dispatch_op(
                    &provider, op, args,
                )))
            }));
        self
    }

    #[must_use]
    pub fn permissions<P: contract::permissions::PermissionsProvider + 'static>(
        mut self,
        provider: P,
    ) -> Self {
        let prefix = format!("permissions.__backend.{}", provider.name());
        self.defs.push(BackendDef {
            domain: "permissions".to_owned(),
            name: provider.name().to_owned(),
            invoke_prefix: prefix.clone(),
            ..Default::default()
        });
        self.dispatchers
            .push(Box::new(move |tool: &str, args: JsonRpcValue| {
                let op = tool
                    .strip_prefix(&prefix)
                    .and_then(|r| r.strip_prefix('.'))?;
                Some(crate::reactor::block_on(
                    contract::permissions::dispatch_op(&provider, op, args),
                ))
            }));
        self
    }

    #[must_use]
    pub fn host_facts<P: contract::host_facts::HostFactsProvider + 'static>(
        mut self,
        provider: P,
    ) -> Self {
        let prefix = format!("host_facts.__backend.{}", provider.name());
        self.defs.push(crate::backend_def::host_facts_backend_def(
            provider.name(),
            &prefix,
        ));
        self.dispatchers
            .push(Box::new(move |tool: &str, args: JsonRpcValue| {
                let op = tool
                    .strip_prefix(&prefix)
                    .and_then(|r| r.strip_prefix('.'))?;
                Some(crate::reactor::block_on(contract::host_facts::dispatch_op(
                    &provider, op, args,
                )))
            }));
        self
    }

    #[cfg(feature = "notify")]
    #[must_use]
    pub fn notify<P: crate::notify::NotifyProvider + 'static>(mut self, provider: P) -> Self {
        for ep in provider.endpoints() {
            self.defs.push(BackendDef {
                domain: "notifications".to_owned(),
                name: ep.name.clone(),
                endpoint: ep.base_url.clone(),
                capabilities: vec!["emit".to_owned()],
                invoke_prefix: format!("notify.__backend.{}", ep.name),
                ..Default::default()
            });
        }
        self.dispatchers
            .push(Box::new(move |tool: &str, args: JsonRpcValue| {
                let rest = tool.strip_prefix("notify.__backend.")?;
                let (endpoint, op) = rest.rsplit_once('.')?;
                Some(crate::reactor::block_on(crate::notify::dispatch_op(
                    &provider, endpoint, op, args,
                )))
            }));
        self
    }

    #[must_use]
    pub fn agents(mut self, registration: crate::abi::AgentRegistration) -> Self {
        let prefix = format!("agents.__backend.{}", registration.name);
        self.defs.push(BackendDef {
            domain: "agents".to_owned(),
            name: registration.name.clone(),
            invoke_prefix: prefix.clone(),
            ..Default::default()
        });
        let registered = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        self.dispatchers
            .push(Box::new(move |tool: &str, _args: JsonRpcValue| {
                tool.strip_prefix(&prefix)
                    .and_then(|r| r.strip_prefix('.'))?;
                if !registered.load(std::sync::atomic::Ordering::Acquire) {
                    match crate::agents::register(&registration) {
                        Ok(()) => registered.store(true, std::sync::atomic::Ordering::Release),
                        Err(e) => {
                            return Some(Err(JsonRpcValue::String(format!(
                                "agents.register failed: {e}"
                            ))));
                        }
                    }
                }
                Some(Ok(serde_json::json!([])))
            }));
        self
    }

    #[must_use]
    pub fn tool_backend(mut self, def: BackendDef) -> Self {
        self.defs.push(def);
        self
    }

    fn seam_host<F>(self, domain: &str, name: &str, call: F) -> Self
    where
        F: Fn(&str, JsonRpcValue) -> Result<JsonRpcValue, JsonRpcValue> + 'static,
    {
        let prefix = format!("{domain}.__backend.{name}");
        let def = BackendDef {
            domain: domain.to_owned(),
            name: name.to_owned(),
            invoke_prefix: prefix.clone(),
            ..Default::default()
        };
        self.backend(
            def,
            Box::new(move |tool: &str, args: JsonRpcValue| {
                let op = tool.strip_prefix(&prefix)?.strip_prefix('.')?;
                Some(call(op, args))
            }),
        )
    }

    #[must_use]
    pub fn download<H: contract::download::DownloadHost + 'static>(self, host: H) -> Self {
        let name = host.name().to_owned();
        self.seam_host("download", &name, move |op, args| {
            crate::reactor::block_on(contract::download::dispatch_op(&host, op, args))
        })
    }

    #[must_use]
    pub fn task<H: contract::task::TaskHost + 'static>(self, host: H) -> Self {
        let name = host.name().to_owned();
        self.seam_host("task", &name, move |op, args| {
            crate::reactor::block_on(contract::task::dispatch_op(&host, op, args))
        })
    }

    #[must_use]
    pub fn schedule<H: contract::schedule::ScheduleHost + 'static>(self, host: H) -> Self {
        let name = host.name().to_owned();
        self.seam_host("schedule", &name, move |op, args| {
            crate::reactor::block_on(contract::schedule::dispatch_op(&host, op, args))
        })
    }

    #[must_use]
    pub fn registry<H: contract::registry::RegistryHost + 'static>(self, host: H) -> Self {
        let name = host.name().to_owned();
        self.seam_host("registry", &name, move |op, args| {
            crate::reactor::block_on(contract::registry::dispatch_op(&host, op, args))
        })
    }

    #[must_use]
    pub fn backend(mut self, def: BackendDef, dispatcher: Dispatcher) -> Self {
        self.defs.push(def);
        self.dispatchers.push(dispatcher);
        self
    }

    #[must_use]
    pub fn tool_calls(mut self, entries: &[&str]) -> Self {
        self.tool_calls = entries.iter().map(ToString::to_string).collect();
        self
    }

    pub fn serve(self) -> anyhow::Result<()> {
        utils::set_build_kind!();
        #[cfg(feature = "http")]
        tls::ensure_crypto_provider();
        serve(self.into_spec(&tool_registry::INVENTORY_DISPATCHER)?)
    }

    pub fn validate(&self) -> anyhow::Result<()> {
        if self.invalid.is_empty() {
            Ok(())
        } else {
            anyhow::bail!("{}", self.invalid.join("; "))
        }
    }

    pub fn into_spec(
        self,
        dispatcher: &'static tool_registry::ToolDispatcher,
    ) -> anyhow::Result<PluginSpec> {
        self.validate()?;
        let schema_json = with_instance_config(&self.name, self.schema_json, self.instance_config)?;
        let prefixes = if self.prefixes.is_empty() {
            vec![format!("{}.", self.name)]
        } else {
            self.prefixes
        };
        let dispatchers = self.dispatchers;
        let backend_dispatch: Option<BackendDispatch> = if dispatchers.is_empty() {
            None
        } else {
            Some(Box::new(move |tool: &str, args: JsonRpcValue| {
                dispatchers.iter().find_map(|d| d(tool, args.clone()))
            }))
        };
        Ok(PluginSpec {
            name: self.name,
            version: self.version,
            prefixes,
            backends_json: crate::backend_def::backends_json(&with_tool_calls(
                self.defs,
                &self.tool_calls,
            )),
            schema_json,
            backend_dispatch,
            dispatcher,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::media::{MediaBackend, MediaCapability, MediaError, MediaType, MediaUrl};
    use crate::service::{Runtime, ServiceBackend, ServiceCapability};

    struct DemoMedia {
        media_type: MediaType,
    }
    #[orca::seam]
    impl MediaBackend for DemoMedia {
        fn name(&self) -> &'static str {
            "audiobookshelf"
        }
        fn media_type(&self) -> MediaType {
            self.media_type
        }
        fn capabilities(&self) -> Vec<MediaCapability> {
            vec![MediaCapability::ServedBy, MediaCapability::Url]
        }
        fn endpoint(&self) -> String {
            "http://abs:13378".into()
        }
        async fn url(&self) -> Result<MediaUrl, MediaError> {
            Ok(MediaUrl {
                primary: "http://abs:13378".into(),
                alternates: vec![],
            })
        }
        async fn units(&self) -> Result<Vec<crate::media::MediaUnit>, MediaError> {
            let unit = |seq: &str| crate::media::MediaUnit {
                media_type: self.media_type,
                identity: crate::media::MediaIdentity {
                    title: format!("Saga {seq}"),
                    year: None,
                    external_ids: vec![],
                    series: Some(crate::media::SeriesRef {
                        name: "Saga".into(),
                        sequence: Some(seq.into()),
                    }),
                },
                variants: vec![],
                sources: vec![],
                downloaded_by: vec![],
                served_by: vec![],
            };
            Ok(vec![unit("1"), unit("3")])
        }
        async fn scan(
            &self,
            req: &crate::media::MediaScanRequest,
        ) -> Result<crate::media::MediaMutation, MediaError> {
            Ok(crate::media::MediaMutation {
                ok: true,
                message: Some(if req.dry_run { "would scan" } else { "scanned" }.into()),
            })
        }
    }

    struct DemoService;
    impl ServiceBackend for DemoService {
        fn provider(&self) -> &'static str {
            "audiobookshelf"
        }
        fn runtimes(&self) -> Vec<Runtime> {
            vec![Runtime::Docker]
        }
        fn default_port(&self) -> u16 {
            13378
        }
        fn capabilities(&self) -> Vec<ServiceCapability> {
            vec![ServiceCapability::Deploy]
        }
        fn endpoint(&self) -> String {
            "http://abs:13378".into()
        }
    }

    #[test]
    fn prefixes_default_to_the_plugin_name() {
        assert_eq!(
            PluginServer::named("agents", crate::plugin_version!())
                .into_spec(&tool_registry::INVENTORY_DISPATCHER)
                .unwrap()
                .prefixes,
            ["agents."]
        );
    }

    #[test]
    fn explicit_tools_override_the_default_prefix() {
        let spec = PluginServer::named("arr", crate::plugin_version!())
            .tools(["sonarr.", "radarr."])
            .into_spec(&tool_registry::INVENTORY_DISPATCHER)
            .unwrap();
        assert_eq!(spec.prefixes, ["sonarr.", "radarr."]);
    }

    #[cfg(feature = "containers")]
    #[derive(Default)]
    struct DemoRuntime {
        supports: Vec<&'static str>,
    }

    #[cfg(feature = "containers")]
    impl DemoRuntime {
        fn with(supports: &[&'static str]) -> Self {
            Self {
                supports: supports.to_vec(),
            }
        }

        fn supports(&self, cap: &str) -> bool {
            self.supports.contains(&cap)
        }
    }

    #[cfg(feature = "containers")]
    #[orca::seam]
    impl crate::containers::WedgeRecoverer for DemoRuntime {
        async fn attempt_unwedge(
            &self,
            _container: &crate::containers::Container,
        ) -> Result<(), crate::containers::AdapterError> {
            Ok(())
        }
    }

    #[cfg(feature = "containers")]
    #[orca::seam]
    impl crate::containers::RuntimeAdapter for DemoRuntime {
        fn kind(&self) -> crate::containers::RuntimeKind {
            crate::containers::RuntimeKind::Docker
        }
        async fn list(
            &self,
            _f: &crate::containers::ListFilter,
        ) -> Result<Vec<crate::containers::Container>, crate::containers::AdapterError> {
            Ok(Vec::new())
        }
        async fn inspect(
            &self,
            id: &str,
        ) -> Result<crate::containers::Container, crate::containers::AdapterError> {
            Err(crate::containers::AdapterError::NotFound(id.into()))
        }
        async fn start(&self, _id: &str) -> Result<(), crate::containers::AdapterError> {
            Ok(())
        }
        async fn stop(&self, _id: &str) -> Result<(), crate::containers::AdapterError> {
            Ok(())
        }
        async fn restart(&self, _id: &str) -> Result<(), crate::containers::AdapterError> {
            Ok(())
        }
        async fn logs(
            &self,
            _id: &str,
            _t: crate::containers::LogTail,
        ) -> Result<String, crate::containers::AdapterError> {
            Ok(String::new())
        }
        fn wedge_recoverer(&self) -> Option<&dyn crate::containers::WedgeRecoverer> {
            let recoverer: &dyn crate::containers::WedgeRecoverer = self;
            self.supports(crate::containers::CAP_WEDGE_RECOVER)
                .then_some(recoverer)
        }
    }

    #[cfg(feature = "containers")]
    fn runtime_capabilities(runtime: DemoRuntime) -> Vec<String> {
        let spec = PluginServer::named("docker", crate::plugin_version!())
            .container_runtime(runtime)
            .into_spec(&tool_registry::INVENTORY_DISPATCHER)
            .unwrap();
        let defs: Vec<BackendDef> = serde_json::from_str(&spec.backends_json).unwrap();
        assert_eq!(defs.len(), 1);
        defs.into_iter().next().unwrap().capabilities
    }

    #[cfg(feature = "containers")]
    #[test]
    fn container_runtime_declares_every_capability_its_adapter_supports() {
        use crate::containers::CAP_WEDGE_RECOVER;
        assert_eq!(
            runtime_capabilities(DemoRuntime::with(&[CAP_WEDGE_RECOVER])),
            [CAP_WEDGE_RECOVER]
        );
        assert!(runtime_capabilities(DemoRuntime::default()).is_empty());
    }

    #[test]
    fn tools_rejects_malformed_prefixes() {
        for bad in [
            "", ".", "..", "sonarr", "a..b.", ".a.", "a b.", "a.\t", "Sonarr.", "a/b.",
        ] {
            let err = PluginServer::named("arr", crate::plugin_version!())
                .tools([bad])
                .validate()
                .expect_err(&format!("{bad:?} must be rejected"));
            assert!(err.to_string().contains("names each ending in"), "{err}");
        }
    }

    #[test]
    fn tools_accepts_dotted_namespaces() {
        let spec = PluginServer::named("arr", crate::plugin_version!())
            .tools(["sonarr.", "media.sonarr.", "home_assistant.", "pocket-id."])
            .into_spec(&tool_registry::INVENTORY_DISPATCHER)
            .unwrap();
        assert_eq!(
            spec.prefixes,
            ["sonarr.", "media.sonarr.", "home_assistant.", "pocket-id."]
        );
    }

    #[test]
    fn a_plugin_reports_its_package_version_with_the_build_kind() {
        assert_eq!(
            PluginServer::named("x", crate::plugin_version!()).version,
            format!("{}{VERSION_SUFFIX}", env!("CARGO_PKG_VERSION"))
        );
        assert!(VERSION_SUFFIX.is_empty() || VERSION_SUFFIX.starts_with("-dev+"));
    }

    #[test]
    fn one_plugin_advertises_service_and_two_media_facets() {
        let spec = PluginServer::named("audiobookshelf", crate::plugin_version!())
            .service(DemoService)
            .media(DemoMedia {
                media_type: MediaType::Audiobooks,
            })
            .media(DemoMedia {
                media_type: MediaType::Podcasts,
            })
            .into_spec(&tool_registry::INVENTORY_DISPATCHER)
            .unwrap();

        let defs: Vec<BackendDef> = serde_json::from_str(&spec.backends_json).unwrap();
        assert_eq!(defs.len(), 3);
        let domains: Vec<&str> = defs.iter().map(|d| d.domain.as_str()).collect();
        assert!(domains.contains(&"service"));
        assert_eq!(domains.iter().filter(|d| **d == "media").count(), 2);
        let media_prefixes: Vec<&str> = defs
            .iter()
            .filter(|d| d.domain == "media")
            .map(|d| d.invoke_prefix.as_str())
            .collect();
        assert!(media_prefixes.contains(&"media.__backend.audiobookshelf.audiobooks"));
        assert!(media_prefixes.contains(&"media.__backend.audiobookshelf.podcasts"));
    }

    #[test]
    fn composed_dispatch_routes_each_facet_and_falls_through() {
        let spec = PluginServer::named("audiobookshelf", crate::plugin_version!())
            .media(DemoMedia {
                media_type: MediaType::Audiobooks,
            })
            .into_spec(&tool_registry::INVENTORY_DISPATCHER)
            .unwrap();
        let dispatch = spec.backend_dispatch.expect("has a dispatcher");
        let got = dispatch(
            "media.__backend.audiobookshelf.audiobooks.url",
            serde_json::json!(null),
        );
        let out = got.expect("facet matched").expect("op ok");
        assert_eq!(
            out.pointer("/primary"),
            Some(&serde_json::json!("http://abs:13378"))
        );
        assert!(dispatch("audiobookshelf.some_tool", serde_json::json!({})).is_none());
    }

    #[test]
    fn media_seam_verbs_dispatch_through_the_facet() {
        let spec = PluginServer::named("audiobookshelf", crate::plugin_version!())
            .media(DemoMedia {
                media_type: MediaType::Audiobooks,
            })
            .into_spec(&tool_registry::INVENTORY_DISPATCHER)
            .unwrap();
        let dispatch = spec.backend_dispatch.expect("has a dispatcher");
        let op = |name: &str, args| {
            dispatch(
                &format!("media.__backend.audiobookshelf.audiobooks.{name}"),
                args,
            )
            .expect("facet matched")
        };

        let scan = op(
            "scan",
            serde_json::json!({"scope": {"kind": "all"}, "dryRun": true}),
        )
        .expect("scan ok");
        assert_eq!(
            scan.pointer("/message"),
            Some(&serde_json::json!("would scan"))
        );

        let audit = op("series_audit", serde_json::json!({})).expect("default audit");
        assert_eq!(audit.pointer("/0/series"), Some(&serde_json::json!("Saga")));
        assert_eq!(
            audit.pointer("/0/missing"),
            Some(&serde_json::json!([{"from": 2, "to": 2}]))
        );

        let refused = op("wanted_list", serde_json::json!(null)).expect_err("not implemented");
        assert!(
            refused.as_str().is_some_and(|m| m.contains("WantedList")),
            "{refused}"
        );
    }

    struct DemoScanner(&'static str);
    impl contract::security::SecurityScanner for DemoScanner {
        fn name(&self) -> &str {
            self.0
        }
        fn scan(
            &self,
            _request: contract::security::ScanRequest,
        ) -> contract::BoxFuture<'_, anyhow::Result<contract::security::ScanReport>> {
            Box::pin(async move {
                Ok(contract::security::ScanReport {
                    complete: true,
                    ..Default::default()
                })
            })
        }
    }

    #[test]
    fn security_facet_advertises_and_routes_its_prefix() {
        let spec = PluginServer::named("sec", crate::plugin_version!())
            .security(DemoScanner("img"))
            .security(DemoScanner("img.x"))
            .into_spec(&tool_registry::INVENTORY_DISPATCHER)
            .unwrap();
        let defs: Vec<BackendDef> = serde_json::from_str(&spec.backends_json).unwrap();
        assert_eq!(defs.len(), 2);
        assert_eq!(defs[0].domain, "security");
        assert_eq!(defs[0].name, "sec/img");
        assert_eq!(defs[0].invoke_prefix, "security.__backend.sec/img");
        let dispatch = spec.backend_dispatch.expect("has a dispatcher");
        let out = dispatch(
            "security.__backend.sec/img.x.scan",
            serde_json::json!({ "unitId": crate::id::new() }),
        )
        .expect("the img.x facet matched, not img")
        .expect("op ok");
        assert_eq!(out.pointer("/complete"), Some(&serde_json::json!(true)));
        let out = dispatch(
            "security.__backend.sec/img.scan",
            serde_json::json!({ "unitId": crate::id::new() }),
        )
        .expect("facet matched")
        .expect("op ok");
        assert_eq!(out.pointer("/complete"), Some(&serde_json::json!(true)));
        assert!(dispatch("security.__backend.other/img.scan", serde_json::json!({})).is_none());
        assert!(dispatch("security.__backend.sec/imgx.scan", serde_json::json!({})).is_none());
    }

    #[test]
    fn a_duplicate_scanner_name_is_refused() {
        let err = PluginServer::named("sec", crate::plugin_version!())
            .security(DemoScanner("img"))
            .security(DemoScanner("img"))
            .validate()
            .expect_err("duplicate scanner must be refused");
        assert!(
            err.to_string()
                .contains("duplicate security scanner 'sec/img'"),
            "{err}"
        );
    }

    #[test]
    fn tool_calls_apply_to_backends_added_after_them() {
        let spec = PluginServer::named("security", crate::plugin_version!())
            .tool_calls(&["workloads.get"])
            .security(DemoScanner("img"))
            .into_spec(&tool_registry::INVENTORY_DISPATCHER)
            .unwrap();
        let defs: Vec<BackendDef> = serde_json::from_str(&spec.backends_json).unwrap();
        assert_eq!(defs.len(), 1);
        assert_eq!(defs[0].tool_calls, ["workloads.get"]);
    }

    #[test]
    fn tool_calls_are_declared_on_every_backend_def() {
        let spec = PluginServer::named("security", crate::plugin_version!())
            .security(DemoScanner("img"))
            .security(DemoScanner("os-pkg"))
            .tool_calls(&["routes.list", "workloads.get"])
            .into_spec(&tool_registry::INVENTORY_DISPATCHER)
            .unwrap();
        let defs: Vec<BackendDef> = serde_json::from_str(&spec.backends_json).unwrap();
        assert_eq!(defs.len(), 2);
        for d in &defs {
            assert_eq!(d.tool_calls, ["routes.list", "workloads.get"]);
        }
    }

    struct DemoAccount;
    impl contract::account::AccountProvider for DemoAccount {
        fn name(&self) -> &'static str {
            "prowlarr"
        }
        fn decl(&self) -> contract::BoxFuture<'_, anyhow::Result<contract::account::AccountDecl>> {
            Box::pin(async {
                Ok(contract::account::AccountDecl {
                    unit_kinds: vec!["prowlarr".into()],
                    account_kinds: vec![contract::account::AccountKind::ApiKey],
                    capabilities: vec![],
                })
            })
        }
        fn set_secret(
            &self,
            req: contract::account::SetSecretRequest,
        ) -> contract::BoxFuture<'_, anyhow::Result<contract::account::AccountOutcome>> {
            Box::pin(async move {
                let v = req.secret.as_ref().unwrap().expose_secret().clone();
                if req.account.account == "boom" {
                    crate::anyhow::bail!("rejected {v}");
                }
                Ok(contract::account::AccountOutcome {
                    executed: true,
                    detail: serde_json::json!({"msg": format!("set to {v}")}),
                    ..Default::default()
                })
            })
        }
    }

    #[test]
    fn account_facet_scrubs_secret_bearing_ops() {
        const VALUE: &str = "facet-s3cr3t-0123456789";
        let spec = PluginServer::named("prowlarr", crate::plugin_version!())
            .account(DemoAccount)
            .into_spec(&tool_registry::INVENTORY_DISPATCHER)
            .unwrap();
        let dispatch = spec.backend_dispatch.expect("has a dispatcher");
        let unit = crate::id::new();
        let out = dispatch(
            "account.__backend.prowlarr.set_secret",
            serde_json::json!({"account": {"unit_id": unit, "account": "api"}, "secret": VALUE}),
        )
        .expect("facet matched")
        .expect("op ok");
        assert_eq!(out.pointer("/executed"), Some(&serde_json::json!(true)));
        assert!(!out.to_string().contains(VALUE), "{out}");
        let err = dispatch(
            "account.__backend.prowlarr.set_secret",
            serde_json::json!({"account": {"unit_id": unit, "account": "boom"}, "secret": VALUE}),
        )
        .expect("facet matched")
        .expect_err("provider error");
        assert!(!err.to_string().contains(VALUE), "{err}");
    }

    #[test]
    fn account_facet_advertises_and_routes_its_prefix() {
        let spec = PluginServer::named("prowlarr", crate::plugin_version!())
            .account(DemoAccount)
            .into_spec(&tool_registry::INVENTORY_DISPATCHER)
            .unwrap();
        let defs: Vec<BackendDef> = serde_json::from_str(&spec.backends_json).unwrap();
        assert_eq!(defs.len(), 1);
        assert_eq!(defs[0].domain, "account");
        assert_eq!(defs[0].invoke_prefix, "account.__backend.prowlarr");
        let dispatch = spec.backend_dispatch.expect("has a dispatcher");
        let out = dispatch("account.__backend.prowlarr.decl", serde_json::json!({}))
            .expect("facet matched")
            .expect("op ok");
        assert_eq!(
            out.pointer("/account_kinds/0"),
            Some(&serde_json::json!("api_key"))
        );
        assert!(dispatch("account.__backend.prowlarrx.decl", serde_json::json!({})).is_none());
    }

    struct DemoTemplateKind;
    impl contract::template_kind::TemplateKindProvider for DemoTemplateKind {
        fn name(&self) -> &'static str {
            "compose"
        }
        fn decl(
            &self,
        ) -> contract::BoxFuture<'_, anyhow::Result<contract::template_kind::TemplateKindDecl>>
        {
            Box::pin(async {
                Ok(contract::template_kind::TemplateKindDecl {
                    kind: "compose".into(),
                    layers: vec![],
                    params_schema: None,
                    unsupported_fields: vec![],
                    runtimes: vec![],
                })
            })
        }
        fn render(
            &self,
            _req: contract::template_kind::RenderRequest,
        ) -> contract::BoxFuture<'_, anyhow::Result<contract::template_kind::RenderedPayload>>
        {
            Box::pin(async { crate::anyhow::bail!("unused") })
        }
        fn apply(
            &self,
            _req: contract::template_kind::ApplyRequest,
        ) -> contract::BoxFuture<'_, anyhow::Result<contract::template_kind::ApplyOutcome>>
        {
            Box::pin(async { crate::anyhow::bail!("unused") })
        }
        fn status(
            &self,
            _req: contract::template_kind::StatusRequest,
        ) -> contract::BoxFuture<'_, anyhow::Result<contract::template_kind::StatusOutcome>>
        {
            Box::pin(async { crate::anyhow::bail!("unused") })
        }
        fn destroy(
            &self,
            _req: contract::template_kind::DestroyRequest,
        ) -> contract::BoxFuture<'_, anyhow::Result<contract::template_kind::ApplyOutcome>>
        {
            Box::pin(async { crate::anyhow::bail!("unused") })
        }
    }

    #[test]
    fn template_kind_facet_advertises_and_routes_its_prefix() {
        let spec = PluginServer::named("compose", crate::plugin_version!())
            .template_kind(DemoTemplateKind)
            .into_spec(&tool_registry::INVENTORY_DISPATCHER)
            .unwrap();
        let defs: Vec<BackendDef> = serde_json::from_str(&spec.backends_json).unwrap();
        assert_eq!(defs.len(), 1);
        assert_eq!(defs[0].domain, "template_kind");
        assert_eq!(defs[0].invoke_prefix, "template_kind.__backend.compose");
        let dispatch = spec.backend_dispatch.expect("has a dispatcher");
        let out = dispatch(
            "template_kind.__backend.compose.decl",
            serde_json::json!({}),
        )
        .expect("facet matched")
        .expect("op ok");
        assert_eq!(out.pointer("/kind"), Some(&serde_json::json!("compose")));
        assert!(
            dispatch(
                "template_kind.__backend.composex.decl",
                serde_json::json!({})
            )
            .is_none()
        );
    }

    struct DemoRealizer;
    impl contract::route::RouteRealizer for DemoRealizer {
        fn name(&self) -> &'static str {
            "edge"
        }
        fn kinds(&self) -> Vec<String> {
            vec!["fqdn".to_owned()]
        }
        fn realize<'a>(
            &'a self,
            _route: &'a crate::route::Route,
            target: &'a contract::route::RealizeTarget,
        ) -> utils::BoxFuture<'a, Result<(), contract::route::RouteError>> {
            let refused = target.host.is_empty();
            Box::pin(async move {
                if refused {
                    Err(contract::route::RouteError::Other("no host".into()))
                } else {
                    Ok(())
                }
            })
        }
        fn withdraw<'a>(
            &'a self,
            _route: &'a crate::route::Route,
        ) -> utils::BoxFuture<'a, Result<(), contract::route::RouteError>> {
            Box::pin(async { Ok(()) })
        }
    }

    struct DemoRules;
    impl contract::network::ItemProvider for DemoRules {
        type Item = contract::network::TrafficRule;
        type Write = contract::network::ResolvedTrafficRule;
        fn name(&self) -> &'static str {
            "edge"
        }
        fn list(
            &self,
        ) -> utils::BoxFuture<'_, anyhow::Result<Vec<contract::network::TrafficRule>>> {
            Box::pin(async { Ok(Vec::new()) })
        }
        fn upsert<'a>(
            &'a self,
            _write: &'a contract::network::ResolvedTrafficRule,
        ) -> utils::BoxFuture<'a, anyhow::Result<()>> {
            Box::pin(async { Ok(()) })
        }
        fn remove<'a>(&'a self, _name: &'a str) -> utils::BoxFuture<'a, anyhow::Result<()>> {
            Box::pin(async { Ok(()) })
        }
    }

    #[test]
    fn network_facets_advertise_their_domains_and_route_their_ops() {
        let spec = PluginServer::named("edge", crate::plugin_version!())
            .route_realizer(DemoRealizer)
            .rule_provider(DemoRules)
            .into_spec(&tool_registry::INVENTORY_DISPATCHER)
            .unwrap();
        let defs: Vec<BackendDef> = serde_json::from_str(&spec.backends_json).unwrap();
        let domains: Vec<(&str, &str)> = defs
            .iter()
            .map(|d| (d.domain.as_str(), d.invoke_prefix.as_str()))
            .collect();
        assert_eq!(
            domains,
            vec![
                ("route", "route.__backend.edge"),
                ("rule", "rule.__backend.edge"),
            ]
        );
        assert_eq!(defs[0].capabilities, vec!["fqdn".to_owned()]);
        let dispatch = spec.backend_dispatch.expect("has a dispatcher");
        let route = serde_json::json!({ "kind": "fqdn", "scheme": "https", "value": "a.example" });
        let realized = dispatch(
            "route.__backend.edge.realize",
            serde_json::json!({ "route": route, "target": { "host": "10.0.0.5" } }),
        )
        .expect("route facet matched");
        assert!(realized.is_ok());
        let refused = dispatch(
            "route.__backend.edge.realize",
            serde_json::json!({ "route": route, "target": { "host": "" } }),
        )
        .expect("route facet matched");
        assert!(refused.is_err());
        let listed = dispatch("rule.__backend.edge.list", serde_json::json!({}))
            .expect("rule facet matched")
            .expect("op ok");
        assert_eq!(listed, serde_json::json!([]));
        assert!(dispatch("network.__backend.edge.list", serde_json::json!({})).is_none());
    }

    #[test]
    fn a_provider_facet_serves_its_seam_under_the_given_domain() {
        let spec = PluginServer::named("edge", crate::plugin_version!())
            .provider_facet(contract::network::NETWORK_DOMAIN, DemoRules)
            .into_spec(&tool_registry::INVENTORY_DISPATCHER)
            .unwrap();
        let defs: Vec<BackendDef> = serde_json::from_str(&spec.backends_json).unwrap();
        assert_eq!(defs[0].domain, "network");
        let dispatch = spec.backend_dispatch.expect("has a dispatcher");
        let listed = dispatch("network.__backend.edge.list", serde_json::json!({}))
            .expect("network facet matched")
            .expect("op ok");
        assert_eq!(listed, serde_json::json!([]));
        assert!(dispatch("rule.__backend.edge.list", serde_json::json!({})).is_none());
    }
}
