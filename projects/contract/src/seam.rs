use std::collections::BTreeMap;
pub use std::marker::PhantomData;
pub use std::sync::Arc;

pub use ::anyhow::Result;
use ::anyhow::anyhow;
use plugin_abi::BackendDef;

pub use crate::backend_thunk::{
    BackendTarget, EmptyReply, InvokeThunk, SeamCallError, WireHooks, call_backend,
    call_backend_blocking, default_on_error, encode_arg, named_args,
};
pub use ::anyhow;
pub use inventory;

use crate::invocation_scope::BackendCall;

#[must_use]
#[inline(never)]
pub fn link() -> Vec<&'static str> {
    [
        crate::agent_host::AgentHostOp::link(),
        crate::app_logs::AppLogProviderOp::link(),
        crate::account::AccountProviderOp::link(),
        crate::change_host::ChangeHostOp::link(),
        crate::cluster_roster::ClusterRosterOp::link(),
        crate::diagnostics::DiagnosticsProviderOp::link(),
        crate::guest_exec::GuestExecOp::link(),
        crate::host_facts::HostFactsProviderOp::link(),
        crate::host_reclaim::HostReclaimProviderOp::link(),
        crate::notification_source::NotificationSourceOp::link(),
        crate::model_backend::ModelBackendProviderOp::link(),
        crate::network::ProviderSeamOp::link(),
        crate::permissions::PermissionsProviderOp::link(),
        crate::release_host::ReleaseHostOp::link(),
        crate::route::RouteRealizerOp::link(),
        crate::runner_host::RunnerHostOp::link(),
        crate::secrets_backend::SecretsBackendOp::link(),
        crate::service_identity::ServiceIdentityProviderOp::link(),
        crate::security::SecurityScannerOp::link(),
        crate::subprocess_env::EnvProviderOp::link(),
        crate::template_kind::TemplateKindProviderOp::link(),
        crate::topology::TopologyCollectorOp::link(),
        crate::tunnel::TunnelProviderOp::link(),
        crate::ups::UpsProviderOp::link(),
        crate::vpn::VpnProviderOp::link(),
        crate::web::WebProviderOp::link(),
        crate::unit::UnitProviderOp::link(),
    ]
    .concat()
}

pub type ResolvedIds = BTreeMap<String, utils::id::Id>;

pub type StringPayloadThunk<E> =
    Arc<dyn Fn(&str, String, Option<BackendCall>) -> Result<String, E> + Send + Sync + 'static>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NameScope {
    Own,
    Agent,
    Namespaced,
    Claimed,
}

pub struct SeamBinding<'a> {
    pub software: &'a str,
    pub def: &'a BackendDef,
    pub invoke: InvokeThunk,
    pub resolved_ids: &'a ResolvedIds,
}

impl std::fmt::Debug for SeamBinding<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SeamBinding")
            .field("software", &self.software)
            .field("def", &self.def.name)
            .finish_non_exhaustive()
    }
}

#[derive(Debug, Clone, Copy)]
pub enum SeamRegister {
    ByName(fn(String, InvokeThunk) -> Result<()>),
    Bound(fn(SeamBinding<'_>) -> Result<()>),
}

#[derive(Debug, Clone, Copy)]
pub struct SeamDomain {
    pub name: &'static str,
    pub label: &'static str,
    pub scope: NameScope,
    pub register: SeamRegister,
    pub deregister: fn(&str) -> bool,
}

inventory::collect!(SeamDomain);

impl SeamDomain {
    #[must_use]
    pub const fn bound(
        name: &'static str,
        register: fn(SeamBinding<'_>) -> Result<()>,
        deregister: fn(&str) -> bool,
    ) -> Self {
        Self {
            name,
            label: name,
            scope: NameScope::Own,
            register: SeamRegister::Bound(register),
            deregister,
        }
    }

    #[must_use]
    pub const fn by_name(
        name: &'static str,
        register: fn(String, InvokeThunk) -> Result<()>,
        deregister: fn(&str) -> bool,
    ) -> Self {
        Self {
            name,
            label: name,
            scope: NameScope::Own,
            register: SeamRegister::ByName(register),
            deregister,
        }
    }

    #[must_use]
    pub const fn scoped(self, scope: NameScope) -> Self {
        Self { scope, ..self }
    }

    #[must_use]
    pub const fn labelled(self, label: &'static str) -> Self {
        Self { label, ..self }
    }

    #[must_use]
    pub fn find(name: &str) -> Option<&'static Self> {
        inventory::iter::<Self>.into_iter().find(|d| d.name == name)
    }

    pub fn register(
        &self,
        software: &str,
        def: &BackendDef,
        invoke: InvokeThunk,
        resolved_ids: &ResolvedIds,
    ) -> Result<()> {
        let registered = match self.register {
            SeamRegister::ByName(register) => register(def.name.clone(), invoke),
            SeamRegister::Bound(register) => register(SeamBinding {
                software,
                def,
                invoke,
                resolved_ids,
            }),
        };
        registered.map_err(|e| anyhow!("register {} backend '{}': {e}", self.label, def.name))
    }

    #[must_use]
    pub fn deregister(&self, name: &str) -> bool {
        (self.deregister)(name)
    }
}

pub trait RegisterOutcome {
    fn into_result(self) -> Result<()>;
}

impl RegisterOutcome for () {
    fn into_result(self) -> Result<()> {
        Ok(())
    }
}

impl<E: Into<anyhow::Error>> RegisterOutcome for std::result::Result<(), E> {
    fn into_result(self) -> Result<()> {
        self.map_err(Into::into)
    }
}

#[must_use]
pub fn string_payload<E: 'static>(
    invoke: InvokeThunk,
    transport: fn(String) -> E,
) -> StringPayloadThunk<E> {
    Arc::new(move |op: &str, args_json: String, call| {
        let args = serde_json::from_str(&args_json)
            .map_err(|e| transport(format!("encode args for '{op}': {e}")))?;
        match invoke(op, args, call) {
            Ok(v) => serde_json::to_string(&v)
                .map_err(|e| transport(format!("decode result for '{op}': {e}"))),
            Err(v) => Err(transport(crate::render_invoke_error(&v))),
        }
    })
}
