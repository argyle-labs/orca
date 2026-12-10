//! Unified multi-facet plugin entrypoint: the [`Plugin`] builder.
//!
//! A plugin is not one domain. Audiobookshelf is a deployable **service** AND a
//! media **server**; lazylibrarian is a **service** AND a media **acquirer**. The
//! per-domain `serve_*_plugin!` macros each emit their own `fn main` advertising
//! exactly one domain, so historically a plugin could only be one thing per
//! binary. That is an accident of how the macros grew, not a property of the wire
//! — [`PluginSpec`](crate::serve::PluginSpec) already carries `backends_json` as a
//! JSON *array* and a single `backend_dispatch`, so one binary can advertise any
//! mix of domain backends.
//!
//! [`Plugin`] is that unified seam. It collects N facets across domains, derives
//! one combined [`BackendDef`] array (via the typed `*_backend_def` builders +
//! the single [`backends_json`](crate::backend_def::backends_json)), and composes
//! each facet's dispatcher into one — so a facet's proxied ops route to that
//! facet's backend, and anything unmatched falls through to the `#[orca_tool]`
//! surface.
//!
//! ```text
//! plugin_toolkit::instrument::bootstrap!();
//!
//! fn main() -> anyhow::Result<()> {
//!     plugin_toolkit::plugin::Plugin::named("audiobookshelf")
//!         .version(env!("CARGO_PKG_VERSION"))
//!         .service(AudiobookshelfBackend::new("audiobookshelf"))
//!         .media(AbsMedia::served(MediaType::Audiobooks))
//!         .media(AbsMedia::served(MediaType::Podcasts))
//!         .serve()
//! }
//! ```
#![cfg(all(feature = "tools", feature = "endpoints"))]
// The builder composes per-facet dispatchers that carry tool args/results as JSON
// `Value` across the socket — the same transport-dynamic boundary serve() lives
// on. Sanctioned escape hatch, scoped to this seam.
#![allow(clippy::disallowed_types)]

use serde_json::Value;

use crate::abi::{BackendDef, TableDef};
use crate::serve::{BackendDispatch, PluginSpec, serve};

/// One facet's proxied-op router: strips its own `{invoke_prefix}` and answers
/// the bare op, or returns `None` so the next facet — or the `#[orca_tool]`
/// surface — gets a shot. Boxed so facets capturing different backend types
/// compose into one homogeneous list.
type Dispatcher = Box<dyn Fn(&str, Value) -> Option<Result<Value, Value>>>;

/// A multi-facet subprocess plugin. Build it up with facet methods, then
/// [`serve`](Plugin::serve). Each dispatch-backed facet (`service`/`storage`/
/// `media`) both advertises its [`BackendDef`] and registers a dispatcher;
/// tool-backed backends (`tool_backend`) advertise a def whose ops are served by
/// the plugin's `#[orca_tool]`s.
pub struct Plugin {
    name: String,
    version: String,
    prefixes: Vec<String>,
    defs: Vec<BackendDef>,
    dispatchers: Vec<Dispatcher>,
    schema_json: String,
    api_surfaces: Vec<(String, &'static [u8])>,
    tool_calls: Vec<String>,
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

impl Plugin {
    /// Start building a plugin named `name` (== its `target_software`). Version
    /// defaults to `"0"`; set it with [`version`](Plugin::version) — plugins pass
    /// `env!("CARGO_PKG_VERSION")` so the handshake reports the real build.
    pub fn named(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            version: "0".to_string(),
            prefixes: Vec::new(),
            defs: Vec::new(),
            dispatchers: Vec::new(),
            schema_json: crate::backend_def::EMPTY_SCHEMAS.to_string(),
            api_surfaces: Vec::new(),
            tool_calls: Vec::new(),
        }
    }

    /// Set the plugin's semantic version (typically `env!("CARGO_PKG_VERSION")`).
    #[must_use]
    pub fn version(mut self, version: impl Into<String>) -> Self {
        self.version = version.into();
        self
    }

    /// Declare tool namespaces this plugin owns (each trailing-dot included, e.g.
    /// `"audiobookshelf."`). The manifest is derived from the linked
    /// `#[orca_tool]` inventory filtered to these prefixes. Call once with all
    /// prefixes, or repeatedly — they accumulate. Without a call the plugin owns
    /// `"<name>."`.
    ///
    /// # Panics
    /// On a prefix that is not one or more `[a-z0-9_-]+` names, each followed
    /// by `.` (e.g. `"sonarr."`, `"media.sonarr."`).
    #[must_use]
    pub fn tools<I, S>(mut self, prefixes: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        for prefix in prefixes.into_iter().map(Into::into) {
            assert!(
                is_namespace_prefix(&prefix),
                "plugin `{}`: tool prefix {prefix:?} must be [a-z0-9_-] names each ending in \".\" (e.g. \"sonarr.\")",
                self.name
            );
            self.prefixes.push(prefix);
        }
        self
    }

    /// Declare plugin-scoped SQL tables (materialized by core at load). Replaces
    /// the default empty declaration.
    #[must_use]
    pub fn schemas(mut self, namespace: &str, tables: Vec<TableDef>) -> Self {
        self.schema_json = crate::backend_def::schemas_json(namespace, tables);
        self
    }

    /// Set the plugin-scoped SQL schema from a pre-built `schemas_json` string —
    /// the escape hatch for a plugin whose schema helper already returns the
    /// serialized form (e.g. `crate::backend_def::schemas_json(ns, tables)`).
    /// Prefer [`schemas`](Plugin::schemas) when you hold the `TableDef`s directly.
    #[must_use]
    pub fn schema_json(mut self, schema_json: impl Into<String>) -> Self {
        self.schema_json = schema_json.into();
        self
    }

    /// Embed an `orca.api-surface/v1` document (e.g. `include_bytes!`) that
    /// orca's generic executor drives; advertised by name and content hash.
    #[must_use]
    pub fn api_surface(mut self, name: impl Into<String>, body: &'static [u8]) -> Self {
        self.api_surfaces.push((name.into(), body));
        self
    }

    /// Register a **service** facet: this plugin deploys/backs-up/serves an app.
    #[must_use]
    pub fn service<B: crate::service::ServiceBackend + 'static>(mut self, backend: B) -> Self {
        let prefix = format!("service.__backend.{}", backend.provider());
        self.defs
            .push(crate::backend_def::service_backend_def(&backend, &prefix));
        self.dispatchers
            .push(Box::new(move |tool: &str, args: Value| {
                let op = tool
                    .strip_prefix(&prefix)
                    .and_then(|r| r.strip_prefix('.'))?;
                Some(crate::reactor::block_on(crate::service::dispatch_op(
                    &backend, op, args,
                )))
            }));
        self
    }

    /// Register a **storage** facet: this plugin realizes/lists a storage backend.
    #[must_use]
    pub fn storage<B: crate::storage::StorageBackend + 'static>(mut self, backend: B) -> Self {
        let prefix = format!("storage.__backend.{}", backend.name());
        self.defs
            .push(crate::backend_def::storage_backend_def(&backend, &prefix));
        self.dispatchers
            .push(Box::new(move |tool: &str, args: Value| {
                let op = tool
                    .strip_prefix(&prefix)
                    .and_then(|r| r.strip_prefix('.'))?;
                Some(crate::reactor::block_on(crate::storage::dispatch_op(
                    &backend, op, args,
                )))
            }));
        self
    }

    /// Register a **media** facet: this plugin acquires (`downloaded_by`) and/or
    /// serves (`served_by`) one media type. Register once per media type the app
    /// handles — the prefix carries the type, so `audiobooks` and `podcasts`
    /// facets of one server never collide.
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
            .push(Box::new(move |tool: &str, args: Value| {
                let op = tool
                    .strip_prefix(&prefix)
                    .and_then(|r| r.strip_prefix('.'))?;
                Some(crate::reactor::block_on(crate::media::dispatch_op(
                    &backend, op, args,
                )))
            }));
        self
    }

    /// Register a **unit** facet: this plugin manages declarative units (a
    /// container-compose stack, an LXC guest, …). The plugin implements the typed
    /// [`UnitProvider`](crate::contract::unit::UnitProvider); the builder emits the
    /// prefix router + `dispatch_op` glue — no hand-written op strings.
    #[must_use]
    pub fn unit<P: crate::contract::unit::UnitProvider + 'static>(mut self, provider: P) -> Self {
        let prefix = format!("unit.__backend.{}", provider.name());
        self.defs
            .push(crate::backend_def::unit_backend_def(&provider, &prefix));
        self.dispatchers
            .push(Box::new(move |tool: &str, args: Value| {
                let op = tool
                    .strip_prefix(&prefix)
                    .and_then(|r| r.strip_prefix('.'))?;
                Some(crate::reactor::block_on(
                    crate::contract::unit::dispatch_op(&provider, op, args),
                ))
            }));
        self
    }

    /// Register a **replication** facet: this plugin observes the sync health of a
    /// replication relationship (the mount-converge failover gate reads it). The
    /// plugin implements the typed
    /// [`ReplicationStatusProvider`](crate::storage::replication_status::ReplicationStatusProvider);
    /// the builder emits the router + `dispatch_op` glue.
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
            .push(Box::new(move |tool: &str, args: Value| {
                let op = tool
                    .strip_prefix(&prefix)
                    .and_then(|r| r.strip_prefix('.'))?;
                Some(crate::reactor::block_on(
                    crate::storage::replication_status::dispatch_op(&provider, op, args),
                ))
            }));
        self
    }

    /// Register a **topology** facet: this plugin reports [`TopologyClaim`]s (one
    /// per colocated child workload) for fleet parent-host inference. The plugin
    /// implements the typed
    /// [`TopologyCollector`](crate::contract::topology::TopologyCollector); the
    /// builder emits the router + `dispatch_op` glue.
    #[must_use]
    pub fn topology<C>(mut self, collector: C) -> Self
    where
        C: crate::contract::topology::TopologyCollector + 'static,
    {
        let prefix = format!("topology.__backend.{}", collector.name());
        self.defs.push(crate::backend_def::topology_backend_def(
            collector.name(),
            &prefix,
        ));
        self.dispatchers
            .push(Box::new(move |tool: &str, args: Value| {
                let op = tool
                    .strip_prefix(&prefix)
                    .and_then(|r| r.strip_prefix('.'))?;
                Some(crate::reactor::block_on(
                    crate::contract::topology::dispatch_op(&collector, op, args),
                ))
            }));
        self
    }

    /// Register a **container_runtime** facet: this plugin drives a container
    /// engine (docker, lxc, …). The plugin implements the typed
    /// [`RuntimeAdapter`](crate::containers::RuntimeAdapter); the builder emits
    /// the router + `dispatch_op` glue.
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
                adapter.supports_build_cache_prune(),
                crate::containers::CAP_BUILD_CACHE_PRUNE,
            ),
            (
                adapter.supports_dangling_image_prune(),
                crate::containers::CAP_DANGLING_IMAGE_PRUNE,
            ),
            (
                adapter.wedge_recoverer().is_some(),
                crate::containers::CAP_WEDGE_RECOVER,
            ),
        ]
        .into_iter()
        .filter(|(supported, _)| *supported)
        .map(|(_, cap)| cap.to_string())
        .collect();
        self.defs.push(BackendDef {
            domain: "container_runtime".to_string(),
            name: kind.to_string(),
            kind: kind.to_string(),
            invoke_prefix: prefix.clone(),
            capabilities,
            ..Default::default()
        });
        self.dispatchers
            .push(Box::new(move |tool: &str, args: Value| {
                let op = tool
                    .strip_prefix(&prefix)
                    .and_then(|r| r.strip_prefix('.'))?;
                Some(crate::reactor::block_on(crate::containers::dispatch_op(
                    &adapter, op, args,
                )))
            }));
        self
    }

    /// Register a **deploy_target** facet: this plugin realizes a deploy target
    /// (a Proxmox guest, an LXC host, …). The plugin implements the typed
    /// [`DeployTarget`](crate::deploy_target::DeployTarget).
    #[must_use]
    pub fn deploy_target<T: crate::deploy_target::DeployTarget + 'static>(
        mut self,
        target: T,
    ) -> Self {
        let prefix = format!("deploy_target.__backend.{}", target.host());
        self.defs
            .push(crate::backend_def::deploy_backend_def(&target, &prefix));
        self.dispatchers
            .push(Box::new(move |tool: &str, args: Value| {
                let op = tool
                    .strip_prefix(&prefix)
                    .and_then(|r| r.strip_prefix('.'))?;
                Some(crate::reactor::block_on(crate::deploy_target::dispatch_op(
                    &target, op, args,
                )))
            }));
        self
    }

    /// Register a **subprocess_env** facet: this plugin injects env vars into the
    /// subprocesses orca spawns (e.g. `DOCKER_HOST`). Implements the typed
    /// [`EnvProvider`](crate::contract::subprocess_env::EnvProvider).
    #[must_use]
    pub fn subprocess_env<P: crate::contract::subprocess_env::EnvProvider + 'static>(
        mut self,
        provider: P,
    ) -> Self {
        let prefix = format!("subprocess_env.__backend.{}", provider.name());
        self.defs.push(BackendDef {
            domain: "subprocess_env".to_string(),
            name: provider.name().to_string(),
            invoke_prefix: prefix.clone(),
            ..Default::default()
        });
        self.dispatchers
            .push(Box::new(move |tool: &str, args: Value| {
                let op = tool
                    .strip_prefix(&prefix)
                    .and_then(|r| r.strip_prefix('.'))?;
                Some(crate::reactor::block_on(
                    crate::contract::subprocess_env::dispatch_op(&provider, op, args),
                ))
            }));
        self
    }

    /// Register a **secrets** facet: this plugin resolves secret references
    /// (1Password, Vaultwarden, …). Implements the typed
    /// [`SecretsBackend`](crate::contract::secrets_backend::SecretsBackend).
    #[must_use]
    pub fn secrets<P: crate::contract::secrets_backend::SecretsBackend + 'static>(
        mut self,
        provider: P,
    ) -> Self {
        let prefix = format!("secrets_backend.__backend.{}", provider.name());
        self.defs.push(crate::backend_def::secrets_backend_def(
            provider.name(),
            &prefix,
        ));
        self.dispatchers
            .push(Box::new(move |tool: &str, args: Value| {
                let op = tool
                    .strip_prefix(&prefix)
                    .and_then(|r| r.strip_prefix('.'))?;
                Some(crate::reactor::block_on(
                    crate::contract::secrets_backend::dispatch_op(&provider, op, args),
                ))
            }));
        self
    }

    /// Register a **ups** facet: this plugin reports/manages UPS power state.
    /// Implements the typed [`UpsProvider`](crate::contract::ups::UpsProvider).
    #[must_use]
    pub fn ups<P: crate::contract::ups::UpsProvider + 'static>(mut self, provider: P) -> Self {
        let prefix = format!("ups.__backend.{}", provider.name());
        self.defs.push(BackendDef {
            domain: "ups".to_string(),
            name: provider.name().to_string(),
            invoke_prefix: prefix.clone(),
            ..Default::default()
        });
        self.dispatchers
            .push(Box::new(move |tool: &str, args: Value| {
                let op = tool
                    .strip_prefix(&prefix)
                    .and_then(|r| r.strip_prefix('.'))?;
                Some(crate::reactor::block_on(crate::contract::ups::dispatch_op(
                    &provider, op, args,
                )))
            }));
        self
    }

    /// Register a **template_kind** facet: this plugin renders and applies one
    /// template kind. Implements the typed
    /// [`TemplateKindProvider`](crate::contract::template_kind::TemplateKindProvider).
    #[must_use]
    pub fn template_kind<P: crate::contract::template_kind::TemplateKindProvider + 'static>(
        mut self,
        provider: P,
    ) -> Self {
        let prefix = format!("template_kind.__backend.{}", provider.name());
        self.defs.push(BackendDef {
            domain: "template_kind".to_string(),
            name: provider.name().to_string(),
            invoke_prefix: prefix.clone(),
            ..Default::default()
        });
        self.dispatchers
            .push(Box::new(move |tool: &str, args: Value| {
                let op = tool
                    .strip_prefix(&prefix)
                    .and_then(|r| r.strip_prefix('.'))?;
                Some(crate::reactor::block_on(
                    crate::contract::template_kind::dispatch_op(&provider, op, args),
                ))
            }));
        self
    }

    #[must_use]
    pub fn account<P: crate::contract::account::AccountProvider + 'static>(
        mut self,
        provider: P,
    ) -> Self {
        let prefix = format!("account.__backend.{}", provider.name());
        self.defs.push(BackendDef {
            domain: "account".to_string(),
            name: provider.name().to_string(),
            invoke_prefix: prefix.clone(),
            ..Default::default()
        });
        self.dispatchers
            .push(Box::new(move |tool: &str, args: Value| {
                let op = tool
                    .strip_prefix(&prefix)
                    .and_then(|r| r.strip_prefix('.'))?;
                Some(crate::reactor::block_on(
                    crate::contract::account::dispatch_op(&provider, op, args),
                ))
            }));
        self
    }

    /// Register a **tunnel** facet: this plugin applies tunnel settings on the
    /// firewall side. Implements [`TunnelProvider`](crate::contract::tunnel::TunnelProvider).
    #[must_use]
    pub fn tunnel<P: crate::contract::tunnel::TunnelProvider + 'static>(
        mut self,
        provider: P,
    ) -> Self {
        let def = crate::backend_def::tunnel_backend_def(provider.name());
        let prefix = def.invoke_prefix.clone();
        self.defs.push(def);
        self.dispatchers
            .push(Box::new(move |tool: &str, args: Value| {
                let op = tool
                    .strip_prefix(&prefix)
                    .and_then(|r| r.strip_prefix('.'))?;
                Some(crate::reactor::block_on(
                    crate::contract::tunnel::dispatch_op(&provider, op, args),
                ))
            }));
        self
    }

    /// Register a **vpn** facet: this plugin issues VPN tunnel
    /// settings. Implements
    /// [`VpnProvider`](crate::contract::vpn::VpnProvider).
    #[must_use]
    pub fn vpn<P: crate::contract::vpn::VpnProvider + 'static>(mut self, provider: P) -> Self {
        let def = crate::backend_def::vpn_backend_def(provider.name());
        let prefix = def.invoke_prefix.clone();
        self.defs.push(def);
        self.dispatchers
            .push(Box::new(move |tool: &str, args: Value| {
                let op = tool
                    .strip_prefix(&prefix)
                    .and_then(|r| r.strip_prefix('.'))?;
                Some(crate::reactor::block_on(crate::contract::vpn::dispatch_op(
                    &provider, op, args,
                )))
            }));
        self
    }

    /// Register a **security** scanner as `<plugin>/<scanner>`. Scanner names
    /// must be unique within the plugin; a duplicate panics at startup.
    #[must_use]
    pub fn security<S: crate::contract::security::SecurityScanner + 'static>(
        mut self,
        scanner: S,
    ) -> Self {
        let name = format!("{}/{}", self.name, scanner.name());
        assert!(
            !self
                .defs
                .iter()
                .any(|d| d.domain == "security" && d.name == name),
            "duplicate security scanner '{name}'"
        );
        let prefix = format!("security.__backend.{name}");
        self.defs.push(BackendDef {
            domain: "security".to_string(),
            name,
            invoke_prefix: prefix.clone(),
            ..Default::default()
        });
        self.dispatchers
            .push(Box::new(move |tool: &str, args: Value| {
                let op = tool
                    .strip_prefix(&prefix)
                    .and_then(|r| r.strip_prefix('.'))
                    .filter(|op| !op.contains('.'))?;
                Some(crate::reactor::block_on(
                    crate::contract::security::dispatch_op(&scanner, op, args),
                ))
            }));
        self
    }

    /// Register a **diagnostics** facet: this plugin diagnoses/repairs an
    /// external subsystem. Implements the typed
    /// [`DiagnosticsProvider`](crate::contract::diagnostics::DiagnosticsProvider).
    #[must_use]
    pub fn diagnostics<P: crate::contract::diagnostics::DiagnosticsProvider + 'static>(
        mut self,
        provider: P,
    ) -> Self {
        let prefix = format!("diagnostics.__backend.{}", provider.name());
        self.defs.push(BackendDef {
            domain: "diagnostics".to_string(),
            name: provider.name().to_string(),
            invoke_prefix: prefix.clone(),
            ..Default::default()
        });
        self.dispatchers
            .push(Box::new(move |tool: &str, args: Value| {
                let op = tool
                    .strip_prefix(&prefix)
                    .and_then(|r| r.strip_prefix('.'))?;
                Some(crate::reactor::block_on(
                    crate::contract::diagnostics::dispatch_op(&provider, op, args),
                ))
            }));
        self
    }

    /// Register a **guest_exec** facet: this plugin runs commands / writes files
    /// inside guests (a QEMU VM over the guest agent, later a container/host over
    /// exec/ssh). Implements the typed
    /// [`GuestExec`](crate::contract::guest_exec::GuestExec).
    #[must_use]
    pub fn guest_exec<P: crate::contract::guest_exec::GuestExec + 'static>(
        mut self,
        provider: P,
    ) -> Self {
        let prefix = format!("guest_exec.__backend.{}", provider.name());
        self.defs.push(BackendDef {
            domain: "guest_exec".to_string(),
            name: provider.name().to_string(),
            invoke_prefix: prefix.clone(),
            ..Default::default()
        });
        self.dispatchers
            .push(Box::new(move |tool: &str, args: Value| {
                let op = tool
                    .strip_prefix(&prefix)
                    .and_then(|r| r.strip_prefix('.'))?;
                Some(crate::reactor::block_on(
                    crate::contract::guest_exec::dispatch_op(&provider, op, args),
                ))
            }));
        self
    }

    /// Register a **permissions** facet: this plugin exposes how to read a path's
    /// permissions and enumerate its reference peers for its filesystem, so the
    /// host serving a share owns permission introspection for it. Implements the
    /// typed [`PermissionsProvider`](crate::contract::permissions::PermissionsProvider).
    #[must_use]
    pub fn permissions<P: crate::contract::permissions::PermissionsProvider + 'static>(
        mut self,
        provider: P,
    ) -> Self {
        let prefix = format!("permissions.__backend.{}", provider.name());
        self.defs.push(BackendDef {
            domain: "permissions".to_string(),
            name: provider.name().to_string(),
            invoke_prefix: prefix.clone(),
            ..Default::default()
        });
        self.dispatchers
            .push(Box::new(move |tool: &str, args: Value| {
                let op = tool
                    .strip_prefix(&prefix)
                    .and_then(|r| r.strip_prefix('.'))?;
                Some(crate::reactor::block_on(
                    crate::contract::permissions::dispatch_op(&provider, op, args),
                ))
            }));
        self
    }

    /// Register a **host_facts** facet: this plugin contributes host inventory
    /// facts. Implements the typed
    /// [`HostFactsProvider`](crate::contract::host_facts::HostFactsProvider).
    #[must_use]
    pub fn host_facts<P: crate::contract::host_facts::HostFactsProvider + 'static>(
        mut self,
        provider: P,
    ) -> Self {
        let prefix = format!("host_facts.__backend.{}", provider.name());
        self.defs.push(crate::backend_def::host_facts_backend_def(
            provider.name(),
            &prefix,
        ));
        self.dispatchers
            .push(Box::new(move |tool: &str, args: Value| {
                let op = tool
                    .strip_prefix(&prefix)
                    .and_then(|r| r.strip_prefix('.'))?;
                Some(crate::reactor::block_on(
                    crate::contract::host_facts::dispatch_op(&provider, op, args),
                ))
            }));
        self
    }

    /// Register a **notify** facet (dynamic backend set): this plugin serves N
    /// notification endpoints (one per DB row). Implements the typed
    /// [`NotifyProvider`](crate::notify::NotifyProvider) — the builder advertises
    /// one def per endpoint and routes `notify.__backend.<endpoint>.emit` to the
    /// resolved typed [`Backend`](crate::notify::Backend).
    #[cfg(feature = "notify")]
    #[must_use]
    pub fn notify<P: crate::notify::NotifyProvider + 'static>(mut self, provider: P) -> Self {
        for ep in provider.endpoints() {
            self.defs.push(BackendDef {
                domain: "notifications".to_string(),
                name: ep.name.clone(),
                endpoint: ep.base_url.clone(),
                capabilities: vec!["emit".to_string()],
                invoke_prefix: format!("notify.__backend.{}", ep.name),
                ..Default::default()
            });
        }
        self.dispatchers
            .push(Box::new(move |tool: &str, args: Value| {
                let rest = tool.strip_prefix("notify.__backend.")?;
                let (endpoint, op) = rest.rsplit_once('.')?;
                Some(crate::reactor::block_on(crate::notify::dispatch_op(
                    &provider, endpoint, op, args,
                )))
            }));
        self
    }

    /// Register an **agents** facet: contribute agents, slash-commands, hooks,
    /// skills, and prompt-fragments to orca core's roster. ANY plugin may add its
    /// own agents this way — the `agents` plugin is just the baseline roster, not
    /// a privileged special case. Call it repeatedly to push several providers.
    ///
    /// The builder advertises the `domain = "agents"` trigger backend; the
    /// `agents.register` capability needs a live cap sink, which only exists while
    /// the plugin is servicing an `Invoke`, so the push happens the first time
    /// orca drives the backend (idempotent thereafter).
    #[must_use]
    pub fn agents(mut self, registration: crate::abi::AgentRegistration) -> Self {
        let prefix = format!("agents.__backend.{}", registration.name);
        self.defs.push(BackendDef {
            domain: "agents".to_string(),
            name: registration.name.clone(),
            invoke_prefix: prefix.clone(),
            ..Default::default()
        });
        let registered = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        self.dispatchers
            .push(Box::new(move |tool: &str, _args: Value| {
                tool.strip_prefix(&prefix)
                    .and_then(|r| r.strip_prefix('.'))?;
                if !registered.load(std::sync::atomic::Ordering::Acquire) {
                    match crate::agents::register(registration.clone()) {
                        Ok(()) => registered.store(true, std::sync::atomic::Ordering::Release),
                        Err(e) => {
                            return Some(Err(Value::String(format!(
                                "agents.register failed: {e}"
                            ))));
                        }
                    }
                }
                Some(Ok(serde_json::json!([])))
            }));
        self
    }

    /// Advertise a domain backend whose proxied ops are served by the plugin's
    /// own `#[orca_tool]` surface (service_identity) — def only, no dispatcher.
    /// Build the def with the matching `crate::backend_def::*_backend_def` helper.
    #[must_use]
    pub fn tool_backend(mut self, def: BackendDef) -> Self {
        self.defs.push(def);
        self
    }

    /// Escape hatch: advertise a backend with a custom dispatcher, for a domain
    /// the typed facet methods don't cover yet (deploy / replication / backup).
    /// `dispatcher` must strip its own `{invoke_prefix}` and answer the bare op,
    /// or return `None` to fall through.
    #[must_use]
    pub fn backend(mut self, def: BackendDef, dispatcher: Dispatcher) -> Self {
        self.defs.push(def);
        self.dispatchers.push(dispatcher);
        self
    }

    #[must_use]
    pub fn tool_calls(mut self, entries: &[&str]) -> Self {
        self.tool_calls = entries.iter().map(|e| e.to_string()).collect();
        self
    }

    /// Serve until orca shuts the plugin down. Composes every facet's dispatcher
    /// into the single [`PluginSpec::backend_dispatch`] (first match wins; a miss
    /// falls through to `#[orca_tool]` dispatch) and serializes all facet defs
    /// into one `backends_json`.
    pub fn serve(self) -> crate::anyhow::Result<()> {
        serve(self.into_spec())
    }

    /// Build the [`PluginSpec`] without serving — the composed dispatch + merged
    /// backends. Split out so a test can drive facet routing over an in-memory
    /// socket pair (see [`crate::serve::serve_on`]).
    pub fn into_spec(self) -> PluginSpec {
        let prefixes = if self.prefixes.is_empty() {
            vec![format!("{}.", self.name)]
        } else {
            self.prefixes
        };
        let dispatchers = self.dispatchers;
        let backend_dispatch: Option<BackendDispatch> = if dispatchers.is_empty() {
            None
        } else {
            Some(Box::new(move |tool: &str, args: Value| {
                for d in &dispatchers {
                    if let Some(res) = d(tool, args.clone()) {
                        return Some(res);
                    }
                }
                None
            }))
        };
        PluginSpec {
            name: self.name,
            version: self.version,
            prefixes,
            backends_json: crate::backend_def::backends_json(with_tool_calls(
                self.defs,
                &self.tool_calls,
            )),
            schema_json: self.schema_json,
            backend_dispatch,
            api_surfaces: self.api_surfaces,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::media::{MediaBackend, MediaCapability, MediaError, MediaType, MediaUrl};
    use crate::service::{Runtime, ServiceBackend, ServiceCapability};

    // A media served_by backend for one type, answering `url`.
    struct DemoMedia {
        media_type: MediaType,
    }
    #[crate::orca_async]
    impl MediaBackend for DemoMedia {
        fn name(&self) -> &str {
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
        async fn url(&self) -> std::result::Result<MediaUrl, MediaError> {
            Ok(MediaUrl {
                primary: "http://abs:13378".into(),
                alternates: vec![],
            })
        }
    }

    struct DemoService;
    impl ServiceBackend for DemoService {
        fn provider(&self) -> &str {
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
        assert_eq!(Plugin::named("agents").into_spec().prefixes, ["agents."]);
    }

    #[test]
    fn explicit_tools_override_the_default_prefix() {
        let spec = Plugin::named("arr")
            .tools(["sonarr.", "radarr."])
            .into_spec();
        assert_eq!(spec.prefixes, ["sonarr.", "radarr."]);
    }

    #[cfg(feature = "containers")]
    #[derive(Default)]
    struct DemoRuntime {
        build_cache_prune: bool,
        dangling_image_prune: bool,
        wedge_recover: bool,
    }

    #[cfg(feature = "containers")]
    #[crate::orca_async]
    impl crate::containers::WedgeRecoverer for DemoRuntime {
        async fn attempt_unwedge(
            &self,
            _container: &crate::containers::Container,
        ) -> std::result::Result<(), crate::containers::AdapterError> {
            Ok(())
        }
    }

    #[cfg(feature = "containers")]
    #[crate::orca_async]
    impl crate::containers::RuntimeAdapter for DemoRuntime {
        fn kind(&self) -> crate::containers::RuntimeKind {
            crate::containers::RuntimeKind::Docker
        }
        async fn list(
            &self,
            _f: &crate::containers::ListFilter,
        ) -> std::result::Result<Vec<crate::containers::Container>, crate::containers::AdapterError>
        {
            Ok(Vec::new())
        }
        async fn inspect(
            &self,
            id: &str,
        ) -> std::result::Result<crate::containers::Container, crate::containers::AdapterError>
        {
            Err(crate::containers::AdapterError::NotFound(id.into()))
        }
        async fn start(
            &self,
            _id: &str,
        ) -> std::result::Result<(), crate::containers::AdapterError> {
            Ok(())
        }
        async fn stop(
            &self,
            _id: &str,
        ) -> std::result::Result<(), crate::containers::AdapterError> {
            Ok(())
        }
        async fn restart(
            &self,
            _id: &str,
        ) -> std::result::Result<(), crate::containers::AdapterError> {
            Ok(())
        }
        async fn logs(
            &self,
            _id: &str,
            _t: crate::containers::LogTail,
        ) -> std::result::Result<String, crate::containers::AdapterError> {
            Ok(String::new())
        }
        fn supports_build_cache_prune(&self) -> bool {
            self.build_cache_prune
        }
        fn supports_dangling_image_prune(&self) -> bool {
            self.dangling_image_prune
        }
        fn wedge_recoverer(&self) -> Option<&dyn crate::containers::WedgeRecoverer> {
            self.wedge_recover.then_some(self as _)
        }
    }

    #[cfg(feature = "containers")]
    fn runtime_capabilities(runtime: DemoRuntime) -> Vec<String> {
        let spec = Plugin::named("docker")
            .container_runtime(runtime)
            .into_spec();
        let defs: Vec<BackendDef> = serde_json::from_str(&spec.backends_json).unwrap();
        assert_eq!(defs.len(), 1);
        defs.into_iter().next().unwrap().capabilities
    }

    #[cfg(feature = "containers")]
    #[test]
    fn container_runtime_declares_every_capability_its_adapter_supports() {
        use crate::containers::{
            CAP_BUILD_CACHE_PRUNE, CAP_DANGLING_IMAGE_PRUNE, CAP_WEDGE_RECOVER,
        };
        assert_eq!(
            runtime_capabilities(DemoRuntime {
                build_cache_prune: true,
                dangling_image_prune: true,
                wedge_recover: true,
            }),
            [
                CAP_BUILD_CACHE_PRUNE,
                CAP_DANGLING_IMAGE_PRUNE,
                CAP_WEDGE_RECOVER
            ]
        );
        assert_eq!(
            runtime_capabilities(DemoRuntime {
                build_cache_prune: true,
                ..Default::default()
            }),
            [CAP_BUILD_CACHE_PRUNE]
        );
        assert_eq!(
            runtime_capabilities(DemoRuntime {
                dangling_image_prune: true,
                ..Default::default()
            }),
            [CAP_DANGLING_IMAGE_PRUNE]
        );
        assert_eq!(
            runtime_capabilities(DemoRuntime {
                wedge_recover: true,
                ..Default::default()
            }),
            [CAP_WEDGE_RECOVER]
        );
        assert!(runtime_capabilities(DemoRuntime::default()).is_empty());
    }

    #[test]
    fn tools_rejects_malformed_prefixes() {
        for bad in [
            "", ".", "..", "sonarr", "a..b.", ".a.", "a b.", "a.\t", "Sonarr.", "a/b.",
        ] {
            let panicked = std::panic::catch_unwind(|| drop(Plugin::named("arr").tools([bad])));
            let msg = panicked.expect_err(&format!("{bad:?} must be rejected"));
            let msg = msg
                .downcast_ref::<String>()
                .expect("formatted panic message");
            assert!(msg.contains("names each ending in"), "{msg}");
        }
    }

    #[test]
    fn tools_accepts_dotted_namespaces() {
        let spec = Plugin::named("arr")
            .tools(["sonarr.", "media.sonarr.", "home_assistant.", "pocket-id."])
            .into_spec();
        assert_eq!(
            spec.prefixes,
            ["sonarr.", "media.sonarr.", "home_assistant.", "pocket-id."]
        );
    }

    #[test]
    fn one_plugin_advertises_service_and_two_media_facets() {
        let spec = Plugin::named("audiobookshelf")
            .version("1.2.3")
            .service(DemoService)
            .media(DemoMedia {
                media_type: MediaType::Audiobooks,
            })
            .media(DemoMedia {
                media_type: MediaType::Podcasts,
            })
            .into_spec();

        // All three facets ride ONE backends array.
        let defs: Vec<BackendDef> = serde_json::from_str(&spec.backends_json).unwrap();
        assert_eq!(defs.len(), 3);
        let domains: Vec<&str> = defs.iter().map(|d| d.domain.as_str()).collect();
        assert!(domains.contains(&"service"));
        assert_eq!(domains.iter().filter(|d| **d == "media").count(), 2);
        // Media facets get distinct, type-qualified invoke prefixes (no collision).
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
        let spec = Plugin::named("audiobookshelf")
            .media(DemoMedia {
                media_type: MediaType::Audiobooks,
            })
            .into_spec();
        let dispatch = spec.backend_dispatch.expect("has a dispatcher");
        // The audiobooks media facet answers its `url` op.
        let got = dispatch(
            "media.__backend.audiobookshelf.audiobooks.url",
            serde_json::json!(null),
        );
        let out = got.expect("facet matched").expect("op ok");
        assert_eq!(out["primary"], "http://abs:13378");
        // An unrelated tool falls through (None → #[orca_tool] dispatch).
        assert!(dispatch("audiobookshelf.some_tool", serde_json::json!({})).is_none());
    }

    struct DemoScanner(&'static str);
    impl crate::contract::security::SecurityScanner for DemoScanner {
        fn name(&self) -> &str {
            self.0
        }
        fn scan(
            &self,
            _request: crate::contract::security::ScanRequest,
        ) -> crate::contract::BoxFuture<
            '_,
            crate::anyhow::Result<crate::contract::security::ScanReport>,
        > {
            Box::pin(async move {
                Ok(crate::contract::security::ScanReport {
                    complete: true,
                    ..Default::default()
                })
            })
        }
    }

    #[test]
    fn security_facet_advertises_and_routes_its_prefix() {
        let spec = Plugin::named("sec")
            .security(DemoScanner("img"))
            .security(DemoScanner("img.x"))
            .into_spec();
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
        assert_eq!(out["complete"], true);
        let out = dispatch(
            "security.__backend.sec/img.scan",
            serde_json::json!({ "unitId": crate::id::new() }),
        )
        .expect("facet matched")
        .expect("op ok");
        assert_eq!(out["complete"], true);
        assert!(dispatch("security.__backend.other/img.scan", serde_json::json!({})).is_none());
        assert!(dispatch("security.__backend.sec/imgx.scan", serde_json::json!({})).is_none());
    }

    #[test]
    #[should_panic(expected = "duplicate security scanner 'sec/img'")]
    fn a_duplicate_scanner_name_is_refused() {
        drop(
            Plugin::named("sec")
                .security(DemoScanner("img"))
                .security(DemoScanner("img")),
        );
    }

    #[test]
    fn tool_calls_apply_to_backends_added_after_them() {
        let spec = Plugin::named("security")
            .tool_calls(&["guest.read_packages"])
            .security(DemoScanner("img"))
            .into_spec();
        let defs: Vec<BackendDef> = serde_json::from_str(&spec.backends_json).unwrap();
        assert_eq!(defs.len(), 1);
        assert_eq!(defs[0].tool_calls, ["guest.read_packages"]);
    }

    #[test]
    fn tool_calls_are_declared_on_every_backend_def() {
        let spec = Plugin::named("security")
            .security(DemoScanner("img"))
            .security(DemoScanner("os-pkg"))
            .tool_calls(&["system.topology", "guest.read_packages"])
            .into_spec();
        let defs: Vec<BackendDef> = serde_json::from_str(&spec.backends_json).unwrap();
        assert_eq!(defs.len(), 2);
        for d in &defs {
            assert_eq!(d.tool_calls, ["system.topology", "guest.read_packages"]);
        }
    }

    struct DemoAccount;
    impl crate::contract::account::AccountProvider for DemoAccount {
        fn name(&self) -> &str {
            "prowlarr"
        }
        fn decl(
            &self,
        ) -> crate::contract::BoxFuture<
            '_,
            crate::anyhow::Result<crate::contract::account::AccountDecl>,
        > {
            Box::pin(async {
                Ok(crate::contract::account::AccountDecl {
                    unit_kinds: vec!["prowlarr".into()],
                    account_kinds: vec![crate::contract::account::AccountKind::ApiKey],
                    capabilities: vec![],
                })
            })
        }
        fn set_secret(
            &self,
            req: crate::contract::account::SetSecretRequest,
        ) -> crate::contract::BoxFuture<
            '_,
            crate::anyhow::Result<crate::contract::account::AccountOutcome>,
        > {
            Box::pin(async move {
                let v = req.secret.as_ref().unwrap().expose_secret().clone();
                if req.account.account == "boom" {
                    crate::anyhow::bail!("rejected {v}");
                }
                Ok(crate::contract::account::AccountOutcome {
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
        let spec = Plugin::named("prowlarr").account(DemoAccount).into_spec();
        let dispatch = spec.backend_dispatch.expect("has a dispatcher");
        let unit = crate::id::new();
        let out = dispatch(
            "account.__backend.prowlarr.set_secret",
            serde_json::json!({"account": {"unit_id": unit, "account": "api"}, "secret": VALUE}),
        )
        .expect("facet matched")
        .expect("op ok");
        assert_eq!(out["executed"], true);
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
        let spec = Plugin::named("prowlarr").account(DemoAccount).into_spec();
        let defs: Vec<BackendDef> = serde_json::from_str(&spec.backends_json).unwrap();
        assert_eq!(defs.len(), 1);
        assert_eq!(defs[0].domain, "account");
        assert_eq!(defs[0].invoke_prefix, "account.__backend.prowlarr");
        let dispatch = spec.backend_dispatch.expect("has a dispatcher");
        let out = dispatch("account.__backend.prowlarr.decl", serde_json::json!({}))
            .expect("facet matched")
            .expect("op ok");
        assert_eq!(out["account_kinds"][0], "api_key");
        assert!(dispatch("account.__backend.prowlarrx.decl", serde_json::json!({})).is_none());
    }

    struct DemoTemplateKind;
    impl crate::contract::template_kind::TemplateKindProvider for DemoTemplateKind {
        fn name(&self) -> &str {
            "compose"
        }
        fn decl(
            &self,
        ) -> crate::contract::BoxFuture<
            '_,
            crate::anyhow::Result<crate::contract::template_kind::TemplateKindDecl>,
        > {
            Box::pin(async {
                Ok(crate::contract::template_kind::TemplateKindDecl {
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
            _req: crate::contract::template_kind::RenderRequest,
        ) -> crate::contract::BoxFuture<
            '_,
            crate::anyhow::Result<crate::contract::template_kind::RenderedPayload>,
        > {
            Box::pin(async { crate::anyhow::bail!("unused") })
        }
        fn apply(
            &self,
            _req: crate::contract::template_kind::ApplyRequest,
        ) -> crate::contract::BoxFuture<
            '_,
            crate::anyhow::Result<crate::contract::template_kind::ApplyOutcome>,
        > {
            Box::pin(async { crate::anyhow::bail!("unused") })
        }
        fn status(
            &self,
            _req: crate::contract::template_kind::StatusRequest,
        ) -> crate::contract::BoxFuture<
            '_,
            crate::anyhow::Result<crate::contract::template_kind::StatusOutcome>,
        > {
            Box::pin(async { crate::anyhow::bail!("unused") })
        }
        fn destroy(
            &self,
            _req: crate::contract::template_kind::DestroyRequest,
        ) -> crate::contract::BoxFuture<
            '_,
            crate::anyhow::Result<crate::contract::template_kind::ApplyOutcome>,
        > {
            Box::pin(async { crate::anyhow::bail!("unused") })
        }
    }

    #[test]
    fn template_kind_facet_advertises_and_routes_its_prefix() {
        let spec = Plugin::named("compose")
            .template_kind(DemoTemplateKind)
            .into_spec();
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
        assert_eq!(out["kind"], "compose");
        assert!(
            dispatch(
                "template_kind.__backend.composex.decl",
                serde_json::json!({})
            )
            .is_none()
        );
    }
}
