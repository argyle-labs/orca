use mesh::fleet_targets::Target;
use system::update::AssetDigest;
use system::update_state::is_newer_full;
use system_plugins::plugin_manager::{
    PluginList, PluginListArgs, PluginLoadStatus, PluginUpdateArgs,
};

use crate::commands::{SystemUpdateArgs, SystemUpdateResult};
use crate::fleet_update::{GateTiming, dispatch_at, health_gate};
use crate::leg_encoding::{LegRoute, probe_system, send_leg};

const PLUGIN_PAGE: u32 = 200;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RollArtifact {
    Daemon,
    Plugin(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RollResult {
    Healthy,
    Restarting,
    Refused(String),
    Failed(String),
    RolledBack(String),
    RollbackFailed(String),
}

#[derive(Debug, Clone, Copy)]
pub struct RollRequest<'a> {
    pub version: &'a str,
    pub digests: &'a [AssetDigest],
    pub from: Option<&'a str>,
}

#[async_trait::async_trait]
pub trait TargetOps: Send + Sync {
    fn is_local(&self) -> bool;
    async fn current(&self) -> Result<Option<String>, String>;
    async fn apply(&self, version: &str, digests: &[AssetDigest]) -> Result<(), String>;
    async fn confirm(&self, version: &str, timing: GateTiming) -> Result<(), String>;
    async fn reprobe(&self);
}

fn norm(v: &str) -> &str {
    v.trim_start_matches('v')
}

#[must_use]
pub fn at_or_past(current: &str, version: &str) -> bool {
    norm(current) == norm(version) || is_newer_full(current, version)
}

pub async fn roll_one_target(ops: &dyn TargetOps, request: RollRequest<'_>) -> RollResult {
    let RollRequest {
        version,
        digests,
        from,
    } = request;
    match ops.current().await {
        Ok(Some(current)) if at_or_past(&current, version) => {
            return RollResult::Refused(format!(
                "it already runs {current}; orca never downgrades"
            ));
        }
        Ok(_) => {}
        Err(e) => return RollResult::Refused(format!("it did not answer before the update: {e}")),
    }
    if let Err(e) = ops.apply(version, digests).await {
        return restore(ops, from, format!("apply failed: {e}")).await;
    }
    if ops.is_local() {
        return RollResult::Restarting;
    }
    match ops.confirm(version, GateTiming::APPLY).await {
        Ok(()) => RollResult::Healthy,
        Err(e) => restore(ops, from, format!("health gate failed: {e}")).await,
    }
}

pub async fn restore(ops: &dyn TargetOps, from: Option<&str>, failure: String) -> RollResult {
    let Some(from) = from else {
        return RollResult::Failed(format!("{failure}; it had no earlier version to restore"));
    };
    if ops.is_local() {
        return RollResult::Failed(format!("{failure}; the controller still runs {from}"));
    }
    ops.reprobe().await;
    let restored = match ops.apply(from, &[]).await {
        Ok(()) => ops.confirm(from, GateTiming::APPLY).await,
        Err(e) => Err(e),
    };
    match restored {
        Ok(()) => RollResult::RolledBack(format!("{failure}; restored {from}")),
        Err(e) => RollResult::RollbackFailed(format!("{failure}; restoring {from} failed: {e}")),
    }
}

#[must_use]
pub fn daemon_apply_args(version: &str, digests: &[AssetDigest]) -> SystemUpdateArgs {
    SystemUpdateArgs {
        self_only: true,
        dry_run_leg: true,
        version: Some(version.to_owned()),
        expected_digests: digests.to_vec(),
        ..Default::default()
    }
}

#[must_use]
pub fn plugin_apply_args(name: &str, version: &str, digests: &[AssetDigest]) -> PluginUpdateArgs {
    PluginUpdateArgs {
        name: name.to_owned(),
        version: Some(version.to_owned()),
        prereleases: system_plugins::plugin_fetch::Prereleases::Include,
        unsigned: system_plugins::plugin_fetch::Unsigned::Refuse,
        expected_digests: digests.to_vec(),
    }
}

#[must_use]
pub fn plugin_converged(state: Option<&(String, PluginLoadStatus)>, version: &str) -> bool {
    state.is_some_and(|(v, status)| *status == PluginLoadStatus::Loaded && norm(v) == norm(version))
}

#[derive(Debug)]
pub struct MeshTarget<'a> {
    target: &'a Target,
    artifact: &'a RollArtifact,
    ctx: &'a contract::ToolCtx,
    route: tokio::sync::Mutex<Option<LegRoute>>,
}

impl<'a> MeshTarget<'a> {
    #[must_use]
    pub fn new(target: &'a Target, artifact: &'a RollArtifact, ctx: &'a contract::ToolCtx) -> Self {
        Self {
            target,
            artifact,
            ctx,
            route: tokio::sync::Mutex::new(None),
        }
    }

    fn probe_ctx(&self) -> contract::ToolCtx {
        let mut ctx = self.ctx.clone();
        ctx.set_dry_run(true);
        ctx
    }

    async fn route(&self) -> LegRoute {
        let mut slot = self.route.lock().await;
        if let Some(route) = *slot {
            return route;
        }
        let route =
            LegRoute::probe(self.target, system::fleet::LegacyPins::Require, self.ctx).await;
        *slot = Some(route);
        route
    }

    pub async fn daemon_version(&self) -> Result<String, String> {
        if !self.target.is_local && db::reachability::is_asleep(&self.target.peer_id) {
            return Err("asleep".to_owned());
        }
        match probe_system(self.target, &self.probe_ctx()).await {
            Ok(SystemUpdateResult::Update(out)) => Ok(out.current_version),
            Ok(
                SystemUpdateResult::Fleet(_)
                | SystemUpdateResult::Capability(_)
                | SystemUpdateResult::Retention(_),
            ) => Err("unexpected non-update system.update result".to_owned()),
            Err(e) => Err(format!("{e:#}")),
        }
    }

    pub async fn plugin_state(
        &self,
        name: &str,
    ) -> Result<Option<(String, PluginLoadStatus)>, String> {
        let args = PluginListArgs {
            limit: Some(PLUGIN_PAGE),
            cursor: None,
        };
        let list = dispatch_at::<PluginList>(self.target, args, &self.probe_ctx())
            .await
            .map_err(|e| format!("{e:#}"))?;
        Ok(list
            .plugins
            .into_iter()
            .find(|p| {
                p.name == name
                    && matches!(
                        p.status,
                        PluginLoadStatus::Loaded | PluginLoadStatus::InstalledNotLoaded
                    )
            })
            .and_then(|p| p.installed_version.map(|v| (v, p.status))))
    }

    async fn plugin_loaded(
        &self,
        name: &str,
        version: &str,
        timing: GateTiming,
    ) -> Result<(), String> {
        let mut streak = 0;
        let mut last = String::from("no probe answered");
        for _ in 0..timing.probes {
            tokio::time::sleep(timing.poll).await;
            match self.plugin_state(name).await {
                Ok(state) if plugin_converged(state.as_ref(), version) => {
                    streak += 1;
                    if streak >= timing.stable {
                        return Ok(());
                    }
                }
                Ok(Some((v, status))) => {
                    streak = 0;
                    last = format!("{v} is {status:?}");
                }
                Ok(None) => {
                    streak = 0;
                    "not installed".clone_into(&mut last);
                }
                Err(e) => {
                    streak = 0;
                    last = e;
                }
            }
        }
        Err(format!(
            "plugin {name} was not loaded on {version} for {} consecutive probes; last: {last}",
            timing.stable
        ))
    }
}

#[async_trait::async_trait]
impl TargetOps for MeshTarget<'_> {
    fn is_local(&self) -> bool {
        self.target.is_local
    }

    async fn current(&self) -> Result<Option<String>, String> {
        match self.artifact {
            RollArtifact::Daemon => self.daemon_version().await.map(Some),
            RollArtifact::Plugin(name) => Ok(self.plugin_state(name).await?.map(|(v, _)| v)),
        }
    }

    async fn apply(&self, version: &str, digests: &[AssetDigest]) -> Result<(), String> {
        match self.artifact {
            RollArtifact::Daemon => {
                let args = daemon_apply_args(version, digests);
                match send_leg(self.target, self.route().await, args, self.ctx)
                    .await
                    .map(|healed| healed.out)
                {
                    Ok(SystemUpdateResult::Update(out)) if out.errors.is_empty() => Ok(()),
                    Ok(SystemUpdateResult::Update(out)) => Err(out.errors.join("; ")),
                    Ok(
                        SystemUpdateResult::Fleet(_)
                        | SystemUpdateResult::Capability(_)
                        | SystemUpdateResult::Retention(_),
                    ) => Err("unexpected non-update system.update result".to_owned()),
                    Err(e) => Err(format!("{e:#}")),
                }
            }
            RollArtifact::Plugin(name) => {
                let args = plugin_apply_args(name, version, digests);
                let out = send_leg(self.target, self.route().await, args, self.ctx)
                    .await
                    .map_err(|e| format!("{e:#}"))?
                    .out;
                if out.executed {
                    Ok(())
                } else {
                    Err(format!("plugin {name} was not updated: {}", out.note))
                }
            }
        }
    }

    async fn confirm(&self, version: &str, timing: GateTiming) -> Result<(), String> {
        match self.artifact {
            RollArtifact::Daemon => health_gate(self.target, version, self.ctx, timing).await,
            RollArtifact::Plugin(name) => self.plugin_loaded(name, version, timing).await,
        }
    }

    async fn reprobe(&self) {
        *self.route.lock().await = None;
    }
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;
    use std::sync::Mutex;

    use super::*;
    use crate::leg_encoding::LegEncoding;

    const PROBES_PER_GATE: u32 = 4;

    struct Scripted {
        local: bool,
        current: Result<Option<String>, String>,
        apply_fails_for: Vec<String>,
        probes: Mutex<VecDeque<Result<String, String>>>,
        applied: Mutex<Vec<(String, usize)>>,
        peer: Mutex<String>,
        route: Mutex<Option<LegEncoding>>,
        encodings: Mutex<Vec<LegEncoding>>,
    }

    impl Scripted {
        fn new(current: &str, probes: &[Result<&str, &str>]) -> Self {
            Self {
                local: false,
                current: Ok(Some(current.to_owned())),
                apply_fails_for: Vec::new(),
                probes: Mutex::new(
                    probes
                        .iter()
                        .map(|p| p.map(str::to_owned).map_err(str::to_owned))
                        .collect(),
                ),
                applied: Mutex::new(Vec::new()),
                peer: Mutex::new(current.to_owned()),
                route: Mutex::new(None),
                encodings: Mutex::new(Vec::new()),
            }
        }
    }

    #[async_trait::async_trait]
    impl TargetOps for Scripted {
        fn is_local(&self) -> bool {
            self.local
        }

        async fn current(&self) -> Result<Option<String>, String> {
            self.current.clone()
        }

        async fn apply(&self, version: &str, digests: &[AssetDigest]) -> Result<(), String> {
            self.applied
                .lock()
                .unwrap()
                .push((version.to_owned(), digests.len()));
            if self.apply_fails_for.iter().any(|v| v == version) {
                return Err(format!("release {version} is gone"));
            }
            let running = self.peer.lock().unwrap().clone();
            let accepts = LegEncoding::for_version(&running);
            let encoding = *self.route.lock().unwrap().get_or_insert(accepts);
            self.encodings.lock().unwrap().push(encoding);
            if encoding != accepts {
                return Err(format!("{running} rejects {encoding:?} args"));
            }
            version.clone_into(&mut self.peer.lock().unwrap());
            Ok(())
        }

        async fn confirm(&self, version: &str, timing: GateTiming) -> Result<(), String> {
            let mut streak = 0;
            for _ in 0..timing.probes.min(PROBES_PER_GATE) {
                let next = self.probes.lock().unwrap().pop_front();
                match next {
                    Some(Ok(v)) if norm(&v) == norm(version) => {
                        streak += 1;
                        if streak >= timing.stable {
                            return Ok(());
                        }
                    }
                    Some(_) => streak = 0,
                    None => break,
                }
            }
            Err(format!("never stable on {version}"))
        }

        async fn reprobe(&self) {
            *self.route.lock().unwrap() = None;
        }
    }

    fn digests() -> Vec<AssetDigest> {
        vec![AssetDigest {
            asset: "orca-0.3.0-x86_64-unknown-linux-gnu".to_owned(),
            sha256: "ab".to_owned(),
        }]
    }

    fn request(digests: &[AssetDigest]) -> RollRequest<'_> {
        RollRequest {
            version: "0.3.0",
            digests,
            from: Some("0.2.9"),
        }
    }

    #[test]
    fn a_lenient_probe_never_counts_as_converged() {
        let out = system::fleet::SystemUpdateOutput {
            current_version: "0.2.9".to_owned(),
            update_available: None,
            ..Default::default()
        };
        assert!(!crate::fleet_update::gate_converged(&out, "0.3.0"));
        let out = system::fleet::SystemUpdateOutput {
            current_version: "0.2.9".to_owned(),
            update_available: Some(false),
            ..Default::default()
        };
        assert!(
            !crate::fleet_update::gate_converged(&out, "0.3.0"),
            "a peer on its own channel's latest is not on the target"
        );
        let out = system::fleet::SystemUpdateOutput {
            current_version: "v0.3.0".to_owned(),
            ..Default::default()
        };
        assert!(crate::fleet_update::gate_converged(&out, "0.3.0"));
        assert!(!crate::fleet_update::gate_converged(
            &system::fleet::SystemUpdateOutput::default(),
            "0.3.0"
        ));
    }

    #[tokio::test]
    async fn a_slow_restart_converges_after_probe_errors() {
        let ops = Scripted::new(
            "0.2.9",
            &[
                Err("connection refused"),
                Err("refused"),
                Ok("0.3.0"),
                Ok("0.3.0"),
            ],
        );
        let d = digests();
        assert_eq!(
            roll_one_target(&ops, request(&d)).await,
            RollResult::Healthy
        );
        assert_eq!(*ops.applied.lock().unwrap(), vec![("0.3.0".to_owned(), 1)]);
    }

    #[tokio::test]
    async fn a_flapping_version_is_not_stable() {
        let ops = Scripted::new(
            "0.2.9",
            &[
                Ok("0.3.0"),
                Ok("0.2.9"),
                Ok("0.3.0"),
                Ok("0.2.9"),
                Ok("0.2.9"),
                Ok("0.2.9"),
            ],
        );
        let d = digests();
        let RollResult::RolledBack(why) = roll_one_target(&ops, request(&d)).await else {
            panic!("a version that never holds must fail and roll back");
        };
        assert!(why.contains("restored 0.2.9"), "{why}");
    }

    #[tokio::test]
    async fn a_restore_reprobes_a_peer_the_apply_moved_past_execute() {
        let ops = Scripted::new("0.2.9", &[Ok("0.2.9"); 6]);
        let d = digests();
        let RollResult::RolledBack(why) = roll_one_target(&ops, request(&d)).await else {
            panic!("the restore must reach the peer in the shape its new version accepts");
        };
        assert!(why.contains("restored 0.2.9"), "{why}");
        assert_eq!(
            *ops.encodings.lock().unwrap(),
            vec![LegEncoding::ExecuteSwitch, LegEncoding::Current]
        );
    }

    #[tokio::test]
    async fn a_downgrade_is_refused_before_any_apply() {
        for current in ["0.3.0", "0.3.1", "v0.3.0"] {
            let ops = Scripted::new(current, &[]);
            let d = digests();
            let result = roll_one_target(&ops, request(&d)).await;
            assert!(
                matches!(result, RollResult::Refused(_)),
                "{current}: {result:?}"
            );
            assert!(ops.applied.lock().unwrap().is_empty());
        }
    }

    #[tokio::test]
    async fn a_target_that_does_not_answer_is_not_applied() {
        let mut ops = Scripted::new("0.2.9", &[]);
        ops.current = Err("no route to host".to_owned());
        let d = digests();
        assert!(matches!(
            roll_one_target(&ops, request(&d)).await,
            RollResult::Refused(_)
        ));
        assert!(ops.applied.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_rollback_to_a_release_that_is_gone_is_reported() {
        let mut ops = Scripted::new("0.2.9", &[]);
        ops.apply_fails_for = vec!["0.2.9".to_owned()];
        let d = digests();
        let RollResult::RollbackFailed(why) = roll_one_target(&ops, request(&d)).await else {
            panic!("restoring a missing release must be a rollback failure");
        };
        assert!(why.contains("release 0.2.9 is gone"), "{why}");
        assert_eq!(
            *ops.applied.lock().unwrap(),
            vec![("0.3.0".to_owned(), 1), ("0.2.9".to_owned(), 0)]
        );
    }

    #[tokio::test]
    async fn the_controller_restarts_instead_of_gating_itself() {
        let mut ops = Scripted::new("0.2.9", &[]);
        ops.local = true;
        let d = digests();
        assert_eq!(
            roll_one_target(&ops, request(&d)).await,
            RollResult::Restarting
        );
    }

    #[test]
    fn a_plugin_that_installs_but_does_not_load_is_not_healthy() {
        let loaded = ("0.0.7".to_owned(), PluginLoadStatus::Loaded);
        let stuck = ("0.0.7".to_owned(), PluginLoadStatus::InstalledNotLoaded);
        let old = ("0.0.6".to_owned(), PluginLoadStatus::Loaded);
        assert!(plugin_converged(Some(&loaded), "v0.0.7"));
        assert!(!plugin_converged(Some(&stuck), "0.0.7"));
        assert!(!plugin_converged(Some(&old), "0.0.7"));
        assert!(!plugin_converged(None, "0.0.7"));
    }

    #[test]
    fn the_apply_args_pin_exactly_the_verified_release() {
        let d = digests();
        let args = daemon_apply_args("0.3.0", &d);
        assert!(args.self_only && args.dry_run_leg);
        assert_eq!(args.version.as_deref(), Some("0.3.0"));
        assert_eq!(args.expected_digests, d);
        assert!(
            args.host_actions.is_empty(),
            "no OS packages, no host actions"
        );
        assert!(args.action.is_none() && args.daemon.is_none());
        assert!(args.id.is_none() && args.fleet_options.is_empty());
        let plugin = plugin_apply_args("caddy", "0.0.7", &d);
        assert_eq!(plugin.version.as_deref(), Some("0.0.7"));
        assert_eq!(plugin.expected_digests, d);
        assert_eq!(
            plugin.unsigned,
            system_plugins::plugin_fetch::Unsigned::Refuse
        );
    }
}
