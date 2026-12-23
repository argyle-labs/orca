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
}

impl CallFlag {
    const fn bit(self) -> u8 {
        match self {
            Self::DryRun => 1,
            Self::Unbound => 1 << 1,
            Self::LocalTransport => 1 << 2,
            Self::SecondFactor => 1 << 3,
            Self::OwnerCli => 1 << 4,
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

#[derive(Clone, Debug)]
pub struct ToolCtx {
    pub config: Arc<crate::config::Config>,
    /// Ambient operator identity for this ctx. Set at `build_tool_ctx` to the
    /// host admin operator on the CLI/daemon path; overridden per-request on
    /// REST via `set_caller` when the request carries a session identity.
    /// Used to mint the signed caller token when a tool dispatches to a remote
    /// peer. `None` on unauthenticated/bootstrap paths.
    auth: Option<crate::CallerIdentity>,
    /// Identity resolved from THIS request (REST session/token user, MCP
    /// authenticated user, verified mesh caller token). Separate from `auth`,
    /// which defaults to the host operator: only this one is forwarded to an
    /// out-of-process plugin, so a peer can never act as the host admin there.
    verified_caller: Option<crate::CallerIdentity>,
    /// Target peer for this invocation. When `Some(peer)` and the tool is not
    /// `local_only`, the dispatcher (macro-emitted stanza) proxies the call
    /// via `RemoteExec` instead of running locally. Populated from the
    /// `--peer <h>` CLI flag, the `X-Orca-Peer` REST header, or an MCP
    /// envelope field. `None` runs locally. Peer routing is opt-out: tools
    /// marked `local_only = true` reject a peer target with a clear error.
    peer_target: Option<String>,
    /// Per-request correlation id, set by REST middleware from the inbound
    /// `x-correlation-id` header (or synthesized if absent). Threaded into
    /// `tracing` spans by tool handlers and propagated as the same header on
    /// outbound mesh dispatch so a single user action traces end-to-end
    /// across every host involved. `None` on CLI/MCP paths until those wire
    /// equivalent ingest points.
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

    /// Set the ambient operator identity. Builder-style; called once at
    /// `build_tool_ctx`.
    #[must_use]
    pub fn with_auth(mut self, auth: crate::CallerIdentity) -> Self {
        self.auth = Some(auth);
        self
    }

    /// Replace the ambient operator identity in-place. Used by REST
    /// `http_dispatch` to swap the host-admin default for the authenticated
    /// session user before invoking a tool — that user's role is what the
    /// recipient peer will resolve from its replicated `users` table.
    pub fn set_caller(&mut self, auth: Option<crate::CallerIdentity>) {
        self.auth = auth;
    }

    /// The ambient operator identity, if one was set.
    #[must_use]
    pub fn caller(&self) -> Option<crate::CallerIdentity> {
        self.auth.clone()
    }

    /// Record the identity a surface verified for this request. Set only from
    /// per-request authentication, never from the host operator session.
    pub fn set_verified_caller(&mut self, caller: Option<crate::CallerIdentity>) {
        self.verified_caller = caller;
    }

    /// The per-request verified identity, if the surface established one.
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

    /// Set the target peer in-place. Called by the CLI dispatcher when
    /// `--peer <h>` is present (and by REST/MCP middleware on equivalent
    /// per-request inputs) before the tool's `OrcaTool::run` fires.
    /// A blank target is kept as given, so it fails to resolve rather than
    /// silently running here; surfaces refuse one before it gets this far.
    pub fn set_peer(&mut self, peer: Option<String>) {
        self.peer_target = peer;
    }

    #[must_use]
    pub fn with_peer(mut self, peer: impl Into<String>) -> Self {
        self.set_peer(Some(peer.into()));
        self
    }

    /// The target peer for this invocation, if one was set.
    #[must_use]
    pub fn peer(&self) -> Option<&str> {
        self.peer_target.as_deref()
    }

    /// Set the per-request correlation id in-place. REST middleware calls this
    /// with the ingested (or synthesized) `x-correlation-id` value before
    /// invoking the tool.
    pub fn set_correlation_id(&mut self, cid: Option<String>) {
        self.correlation_id = cid.filter(|s| !s.trim().is_empty());
    }

    /// The per-request correlation id, if one was set.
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

    pub const fn set_owner_cli(&mut self, owner: bool) {
        self.flags.set(CallFlag::OwnerCli, owner);
    }

    #[must_use]
    pub const fn owner_cli(&self) -> bool {
        self.flags.has(CallFlag::OwnerCli)
    }

    /// Mark this invocation as a dry run (or not).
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

    /// Insert a service handle. `T` is typically `Arc<dyn FooService>` —
    /// the trait-object Arc itself is `Sized + 'static + Send + Sync` and
    /// `Clone`, which is everything the registry needs.
    ///
    /// Coerce the concrete impl at the call site:
    /// ```
    /// # use std::sync::Arc;
    /// # trait FooService: Send + Sync {}
    /// # struct ConcreteFoo;
    /// # impl FooService for ConcreteFoo {}
    /// # fn demo(ctx: &mut contract::ToolCtx) {
    /// let svc: Arc<dyn FooService> = Arc::new(ConcreteFoo);
    /// ctx.register_service(svc);
    /// # }
    /// ```
    pub fn register_service<T: Clone + Send + Sync + 'static>(&mut self, svc: T) -> &mut Self {
        self.services.insert(TypeId::of::<T>(), Arc::new(svc));
        self
    }

    /// Fetch a previously-registered service handle. Errors when nothing is
    /// registered for `T` — every tool that needs a service must have its
    /// host wire one in at startup.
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
    use crate::config::{Config, Model};
    use std::path::PathBuf;

    fn cfg() -> Arc<Config> {
        Arc::new(Config {
            anthropic_api_key: None,
            lmstudio_url: "http://localhost:1234".into(),
            ollama_url: "http://localhost:11434".into(),
            default_model: Model::LMStudio {
                id: String::new(),
                url: String::new(),
            },
            app_dir: PathBuf::from("/tmp"),
            memory_root: PathBuf::from("/tmp"),
            db_path: PathBuf::from("/tmp/test.db"),
            ports: crate::config::Ports::default(),
            env: crate::config::OrcaEnv::default(),
            dev_mode: crate::config::DevMode::Off,
        })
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
        ctx.set_call_chain(vec!["system.list".into()]);
        let shared = ctx.for_shared_fetch();
        assert!(shared.call_chain().is_empty());
        assert_eq!(shared.correlation_id(), None);
        assert!(!shared.dry_run());
        assert_eq!(shared.peer(), None);
        assert_eq!(shared.cache_scope(), ctx.cache_scope());
    }

    #[test]
    fn clone_preserves_services_and_independent_caller_override() {
        // Shared base ctx with one service + the host-admin ambient identity.
        let mut base = ToolCtx::new(cfg()).with_auth(id("host_admin"));
        base.register_service::<Arc<str>>("svc_value".into());

        // REST hot path: clone the shared ctx and swap the caller for this
        // request's authenticated session user.
        let mut per_req = base.clone();
        per_req.set_caller(Some(id("alice")));

        assert_eq!(per_req.caller().unwrap().username, "alice");
        assert_eq!(base.caller().unwrap().username, "host_admin");

        // Services survive the clone — Arc storage shares without copying.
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
