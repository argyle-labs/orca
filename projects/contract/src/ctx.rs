use anyhow::{Result, anyhow};
use std::any::{Any, TypeId};
use std::collections::HashMap;
use std::sync::Arc;

#[derive(Debug, Clone)]
pub struct Outgoing {
    pub caller: Option<crate::CallerIdentity>,
    pub relaying_peer: Option<String>,
    pub correlation_id: Option<String>,
}

#[derive(Clone, Copy, Debug)]
enum CallFlag {
    DryRun,
    Unbound,
    LocalTransport,
    SecondFactor,
    OwnerCli,
    InPerson,
    Mcp,
    StepUp,
}

impl CallFlag {
    const fn bit(self) -> u8 {
        match self {
            Self::DryRun => 1,
            Self::Unbound => 1 << 1,
            Self::LocalTransport => 1 << 2,
            Self::SecondFactor => 1 << 3,
            Self::OwnerCli => 1 << 4,
            Self::InPerson => 1 << 5,
            Self::Mcp => 1 << 6,
            Self::StepUp => 1 << 7,
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
struct CallFlags(u8);

impl CallFlags {
    const fn has(self, flag: CallFlag) -> bool {
        self.0 & flag.bit() != 0
    }

    const fn set(&mut self, flag: CallFlag, on: bool) {
        if on {
            self.0 |= flag.bit();
        } else {
            self.0 &= !flag.bit();
        }
    }
}

/// The plugin a call runs as, set by the host that dispatches it; never taken from the plugin.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PluginPrincipal(pub String);

#[derive(Clone, Debug)]
pub struct ToolCtx {
    pub config: Arc<crate::config::Config>,
    auth: Option<crate::CallerIdentity>,
    verified_caller: Option<crate::CallerIdentity>,
    peer_target: Option<String>,
    correlation_id: Option<String>,
    flags: CallFlags,
    call_chain: Vec<String>,
    call_budget: Option<Arc<std::sync::atomic::AtomicUsize>>,
    services: HashMap<TypeId, Arc<dyn Any + Send + Sync>>,
}

impl ToolCtx {
    #[must_use]
    pub fn new(config: Arc<crate::config::Config>) -> Self {
        Self {
            config,
            auth: None,
            verified_caller: None,
            peer_target: None,
            correlation_id: None,
            flags: CallFlags::default(),
            call_chain: Vec::new(),
            call_budget: None,
            services: HashMap::new(),
        }
    }

    #[must_use]
    pub fn with_auth(mut self, auth: crate::CallerIdentity) -> Self {
        self.auth = Some(auth);
        self
    }

    pub fn set_caller(&mut self, auth: Option<crate::CallerIdentity>) {
        self.auth = auth;
    }

    #[must_use]
    pub fn caller(&self) -> Option<crate::CallerIdentity> {
        self.auth.clone()
    }

    pub fn set_verified_caller(&mut self, caller: Option<crate::CallerIdentity>) {
        self.verified_caller = caller;
    }

    #[must_use]
    pub const fn verified_caller(&self) -> Option<&crate::CallerIdentity> {
        self.verified_caller.as_ref()
    }

    #[must_use]
    pub fn relay_caller(&self) -> Option<crate::CallerIdentity> {
        self.verified_caller
            .clone()
            .or_else(|| (!self.relayed()).then(|| self.auth.clone()).flatten())
    }

    #[must_use]
    pub fn audit_actor(&self) -> String {
        if let Some(caller) = self.relay_caller().filter(|c| !c.username.is_empty()) {
            return caller.username;
        }
        if self.relayed() {
            return "unverified-relay".to_owned();
        }
        self.config
            .env
            .user
            .as_ref()
            .map(|u| u.to_string_lossy().into_owned())
            .filter(|u| !u.is_empty())
            .unwrap_or_else(|| "local".to_owned())
    }

    #[must_use]
    pub fn relayed(&self) -> bool {
        self.service::<crate::mesh_relay::RelayingPeer>().is_ok()
    }

    #[must_use]
    pub fn relay_stops_here(&self) -> bool {
        self.relayed() && self.verified_caller.is_some()
    }

    #[must_use]
    pub fn has_no_role(&self) -> bool {
        self.unbound() || (self.relayed() && self.verified_caller.is_none())
    }

    pub fn set_peer(&mut self, peer: Option<String>) {
        self.peer_target = peer;
    }

    #[must_use]
    pub fn with_peer(mut self, peer: impl Into<String>) -> Self {
        self.set_peer(Some(peer.into()));
        self
    }

    #[must_use]
    pub fn peer(&self) -> Option<&str> {
        self.peer_target.as_deref()
    }

    pub fn set_correlation_id(&mut self, cid: Option<String>) {
        self.correlation_id = cid.filter(|s| !s.trim().is_empty());
    }

    #[must_use]
    pub fn correlation_id(&self) -> Option<&str> {
        self.correlation_id.as_deref()
    }

    #[must_use]
    pub fn outgoing(&self) -> Outgoing {
        Outgoing {
            caller: self.relay_caller(),
            relaying_peer: self
                .service::<crate::mesh_relay::RelayingPeer>()
                .ok()
                .map(|p| p.0),
            correlation_id: self.correlation_id.clone(),
        }
    }

    #[must_use]
    pub fn cache_scope(&self) -> String {
        let Outgoing {
            caller,
            relaying_peer,
            correlation_id: _,
        } = self.outgoing();
        let principal = caller.map_or_else(
            || "anonymous".to_owned(),
            |c| format!("{}:{}:{}", c.user_id, c.role, c.can_mutate),
        );
        format!(
            "{principal}|via={}|verified={}|no_role={}",
            relaying_peer.unwrap_or_default(),
            self.verified_caller.is_some(),
            self.has_no_role()
        )
    }

    #[must_use]
    pub fn for_shared_fetch(&self) -> Self {
        let mut shared = self.clone();
        shared.correlation_id = None;
        shared.flags.set(CallFlag::DryRun, false);
        shared.peer_target = None;
        shared.call_budget = None;
        shared.call_chain = Vec::new();
        shared
    }

    pub const fn set_unbound(&mut self, unbound: bool) {
        self.flags.set(CallFlag::Unbound, unbound);
    }

    #[must_use]
    pub const fn unbound(&self) -> bool {
        self.flags.has(CallFlag::Unbound)
    }

    pub const fn set_local_transport(&mut self, local: bool) {
        self.flags.set(CallFlag::LocalTransport, local);
    }

    #[must_use]
    pub const fn local_transport(&self) -> bool {
        self.flags.has(CallFlag::LocalTransport)
    }

    pub const fn set_second_factor(&mut self, verified: bool) {
        self.flags.set(CallFlag::SecondFactor, verified);
    }

    #[must_use]
    pub const fn second_factor(&self) -> bool {
        self.flags.has(CallFlag::SecondFactor)
    }

    pub const fn set_step_up(&mut self, fresh: bool) {
        self.flags.set(CallFlag::StepUp, fresh);
    }

    #[must_use]
    pub const fn step_up(&self) -> bool {
        self.flags.has(CallFlag::StepUp)
    }

    #[must_use]
    pub fn transport(&self) -> Option<crate::transport::CallerTransport> {
        self.service::<crate::transport::CallerTransport>().ok()
    }

    pub fn reply_header(&self, name: &'static str, value: String) {
        if let Ok(headers) = self.service::<crate::transport::ReplyHeaders>() {
            headers.set(name, value);
        }
    }

    pub const fn set_owner_cli(&mut self, owner: bool) {
        self.flags.set(CallFlag::OwnerCli, owner);
    }

    #[must_use]
    pub const fn owner_cli(&self) -> bool {
        self.flags.has(CallFlag::OwnerCli)
    }

    pub const fn set_in_person(&mut self, in_person: bool) {
        self.flags.set(CallFlag::InPerson, in_person);
    }

    #[must_use]
    pub fn acting_in_person(&self) -> bool {
        self.flags.has(CallFlag::InPerson) && !self.relayed() && self.verified_caller.is_some()
    }

    pub const fn set_via_mcp(&mut self, mcp: bool) {
        self.flags.set(CallFlag::Mcp, mcp);
    }

    #[must_use]
    pub const fn via_mcp(&self) -> bool {
        self.flags.has(CallFlag::Mcp)
    }

    pub const fn set_dry_run(&mut self, dry_run: bool) {
        self.flags.set(CallFlag::DryRun, dry_run);
    }

    #[must_use]
    pub const fn dry_run(&self) -> bool {
        self.flags.has(CallFlag::DryRun)
    }

    pub fn set_call_chain(&mut self, chain: Vec<String>) {
        self.call_chain = chain;
    }

    #[must_use]
    pub fn call_chain(&self) -> &[String] {
        &self.call_chain
    }

    pub fn set_call_budget(&mut self, budget: Option<Arc<std::sync::atomic::AtomicUsize>>) {
        self.call_budget = budget;
    }

    #[must_use]
    pub const fn call_budget(&self) -> Option<&Arc<std::sync::atomic::AtomicUsize>> {
        self.call_budget.as_ref()
    }

    pub fn set_plugin_principal(&mut self, plugin: impl Into<String>) -> &mut Self {
        self.register_service(PluginPrincipal(plugin.into()))
    }

    #[must_use]
    pub fn plugin_principal(&self) -> Option<String> {
        self.service::<PluginPrincipal>().ok().map(|p| p.0)
    }

    pub fn register_service<T: Clone + Send + Sync + 'static>(&mut self, svc: T) -> &mut Self {
        self.services.insert(TypeId::of::<T>(), Arc::new(svc));
        self
    }

    pub fn service<T: Clone + Send + Sync + 'static>(&self) -> Result<T> {
        let any = self
            .services
            .get(&TypeId::of::<T>())
            .ok_or_else(|| anyhow!("no service registered for {}", std::any::type_name::<T>()))?;
        any.downcast_ref::<T>()
            .cloned()
            .ok_or_else(|| anyhow!("service downcast failed for {}", std::any::type_name::<T>()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;
    use std::path::PathBuf;

    fn cfg() -> Arc<Config> {
        Arc::new(Config::under(&PathBuf::from("/tmp")))
    }

    fn id(user: &str) -> crate::CallerIdentity {
        crate::CallerIdentity {
            user_id: format!("u_{user}"),
            username: user.into(),
            role: "admin".into(),
            can_mutate: false,
        }
    }

    #[test]
    fn callers_with_different_roles_get_different_cache_scopes() {
        let admin = ToolCtx::new(cfg()).with_auth(id("ann"));
        let mut viewer_identity = id("ann");
        viewer_identity.role = "viewer".into();
        let viewer = ToolCtx::new(cfg()).with_auth(viewer_identity);
        let other_admin = ToolCtx::new(cfg()).with_auth(id("bob"));
        assert_ne!(admin.cache_scope(), viewer.cache_scope());
        assert_ne!(admin.cache_scope(), other_admin.cache_scope());
        assert_ne!(admin.cache_scope(), ToolCtx::new(cfg()).cache_scope());
        let same_admin = ToolCtx::new(cfg()).with_auth(id("ann"));
        assert_eq!(admin.cache_scope(), same_admin.cache_scope());
    }

    #[test]
    fn relays_from_different_peers_get_different_cache_scopes() {
        let relayed_by = |peer: &str| {
            let mut ctx = ToolCtx::new(cfg());
            ctx.register_service(crate::mesh_relay::RelayingPeer(peer.into()));
            ctx
        };
        assert!(relayed_by("a").relay_caller().is_none());
        assert_ne!(relayed_by("a").cache_scope(), relayed_by("b").cache_scope());
        assert_eq!(relayed_by("a").cache_scope(), relayed_by("a").cache_scope());
    }

    #[test]
    fn a_shared_fetch_carries_no_per_request_state() {
        let mut ctx = ToolCtx::new(cfg()).with_auth(id("ann")).with_peer("p");
        ctx.set_correlation_id(Some("cid-1".into()));
        ctx.set_dry_run(true);
        ctx.set_call_chain(vec!["systems.list".into()]);
        let shared = ctx.for_shared_fetch();
        assert!(shared.call_chain().is_empty());
        assert_eq!(shared.correlation_id(), None);
        assert!(!shared.dry_run());
        assert_eq!(shared.peer(), None);
        assert_eq!(shared.cache_scope(), ctx.cache_scope());
    }

    #[test]
    fn clone_preserves_services_and_independent_caller_override() {
        let mut base = ToolCtx::new(cfg()).with_auth(id("host_admin"));
        base.register_service::<Arc<str>>("svc_value".into());

        let mut per_req = base.clone();
        per_req.set_caller(Some(id("alice")));

        assert_eq!(per_req.caller().unwrap().username, "alice");
        assert_eq!(base.caller().unwrap().username, "host_admin");

        let from_base: Arc<str> = base.service().unwrap();
        let from_clone: Arc<str> = per_req.service().unwrap();
        assert_eq!(&*from_base, "svc_value");
        assert_eq!(&*from_clone, "svc_value");
        assert!(Arc::ptr_eq(&from_base, &from_clone));
    }

    #[test]
    fn dry_run_defaults_off_and_survives_clone() {
        let mut ctx = ToolCtx::new(cfg());
        assert!(!ctx.dry_run());
        ctx.set_dry_run(true);
        assert!(ctx.clone().dry_run());
    }

    #[test]
    fn set_caller_clears_with_none() {
        let mut ctx = ToolCtx::new(cfg()).with_auth(id("host_admin"));
        ctx.set_caller(None);
        assert!(ctx.caller().is_none());
    }

    #[test]
    fn the_host_operator_is_never_the_verified_caller() {
        let mut ctx = ToolCtx::new(cfg()).with_auth(id("host_admin"));
        assert!(ctx.verified_caller().is_none());
        ctx.set_caller(Some(id("alice")));
        assert!(ctx.verified_caller().is_none());
        ctx.set_verified_caller(Some(id("alice")));
        assert_eq!(ctx.verified_caller().unwrap().username, "alice");
    }
}
