use mesh::fleet_targets::{Target, fleet_targets};
use system::system_id::SystemId;
use system_lifecycle::fleet_update::GateTiming;
use system_lifecycle::target_roll::{MeshTarget, RollArtifact, RollRequest, RollResult, TargetOps};

use crate::plan::{Observed, ObservedSystem};
use crate::release::Artifact;

#[async_trait::async_trait]
pub trait FleetDriver: Send + Sync {
    async fn observe(&self, artifact: &Artifact) -> Vec<ObservedSystem>;
}

#[async_trait::async_trait]
pub trait Roller: Send + Sync {
    fn is_local(&self, system: &SystemId) -> bool;
    async fn current(
        &self,
        system: &SystemId,
        artifact: &Artifact,
    ) -> Result<Option<String>, String>;
    async fn roll(
        &self,
        system: &SystemId,
        artifact: &Artifact,
        request: RollRequest<'_>,
    ) -> RollResult;
    async fn confirm(
        &self,
        system: &SystemId,
        artifact: &Artifact,
        version: &str,
        timing: GateTiming,
    ) -> Result<(), String>;
    async fn restore(
        &self,
        system: &SystemId,
        artifact: &Artifact,
        from: Option<&str>,
        failure: String,
    ) -> RollResult;
}

#[must_use]
pub fn roll_artifact(artifact: &Artifact) -> RollArtifact {
    artifact.plugin_name().map_or(RollArtifact::Daemon, |name| {
        RollArtifact::Plugin(name.to_owned())
    })
}

#[derive(Debug)]
pub struct MeshFleet {
    ctx: contract::ToolCtx,
}

impl MeshFleet {
    #[must_use]
    pub const fn new(ctx: contract::ToolCtx) -> Self {
        Self { ctx }
    }

    fn target_for(system: &SystemId) -> Result<Target, String> {
        fleet_targets()
            .map_err(|e| format!("{e:#}"))?
            .into_iter()
            .find(|t| t.peer_id == system.as_str())
            .ok_or_else(|| format!("system {system} is not in the fleet roster"))
    }

    async fn observe_one(&self, t: &Target, artifact: &Artifact) -> Option<ObservedSystem> {
        let id: SystemId = t.peer_id.parse().ok()?;
        let daemon = RollArtifact::Daemon;
        let probe = MeshTarget {
            target: t,
            artifact: &daemon,
            ctx: &self.ctx,
        };
        let orca = probe.daemon_version().await;
        let observed = match (artifact, &orca) {
            (_, Err(why)) => Observed::Unreachable(why.clone()),
            (Artifact::Orca, Ok(v)) => Observed::Version(v.clone()),
            (Artifact::Plugin { name }, Ok(_)) => match probe.plugin_state(name).await {
                Ok(Some((v, _))) => Observed::Version(v),
                Ok(None) => Observed::NotInstalled,
                Err(e) => Observed::Unreachable(e),
            },
        };
        Some(ObservedSystem {
            id,
            host: t.host.clone(),
            artifact: observed,
            orca_version: orca.ok(),
        })
    }
}

#[async_trait::async_trait]
impl FleetDriver for MeshFleet {
    async fn observe(&self, artifact: &Artifact) -> Vec<ObservedSystem> {
        let targets = match fleet_targets() {
            Ok(t) => t,
            Err(e) => {
                tracing::warn!(error = %format!("{e:#}"), "rollout: fleet roster unreadable");
                return Vec::new();
            }
        };
        let probes = targets.iter().map(|t| self.observe_one(t, artifact));
        futures::future::join_all(probes)
            .await
            .into_iter()
            .flatten()
            .collect()
    }
}

#[async_trait::async_trait]
impl Roller for MeshFleet {
    fn is_local(&self, system: &SystemId) -> bool {
        system::host_identity::try_machine_id() == Some(system.as_str())
    }

    async fn current(
        &self,
        system: &SystemId,
        artifact: &Artifact,
    ) -> Result<Option<String>, String> {
        let t = Self::target_for(system)?;
        let artifact = roll_artifact(artifact);
        let ops = MeshTarget {
            target: &t,
            artifact: &artifact,
            ctx: &self.ctx,
        };
        ops.current().await
    }

    async fn roll(
        &self,
        system: &SystemId,
        artifact: &Artifact,
        request: RollRequest<'_>,
    ) -> RollResult {
        let t = match Self::target_for(system) {
            Ok(t) => t,
            Err(e) => return RollResult::Refused(e),
        };
        let artifact = roll_artifact(artifact);
        let pinned = match &artifact {
            RollArtifact::Daemon => system_lifecycle::update_pin::pin_for(system.as_str()),
            RollArtifact::Plugin(name) => system_lifecycle::plugin_pin::HeldPlugins::load()
                .map(|held| held.of(name, system.as_str()).map(str::to_owned)),
        };
        match pinned {
            Ok(Some(pinned)) => {
                return RollResult::Refused(format!("it is pinned to {pinned}"));
            }
            Ok(None) => {}
            Err(e) => {
                return RollResult::Refused(format!("its version pin is unreadable: {e:#}"));
            }
        }
        let ops = MeshTarget {
            target: &t,
            artifact: &artifact,
            ctx: &self.ctx,
        };
        system_lifecycle::target_roll::roll_one_target(&ops, request).await
    }

    async fn confirm(
        &self,
        system: &SystemId,
        artifact: &Artifact,
        version: &str,
        timing: GateTiming,
    ) -> Result<(), String> {
        let t = Self::target_for(system)?;
        let artifact = roll_artifact(artifact);
        let ops = MeshTarget {
            target: &t,
            artifact: &artifact,
            ctx: &self.ctx,
        };
        ops.confirm(version, timing).await
    }

    async fn restore(
        &self,
        system: &SystemId,
        artifact: &Artifact,
        from: Option<&str>,
        failure: String,
    ) -> RollResult {
        let t = match Self::target_for(system) {
            Ok(t) => t,
            Err(e) => return RollResult::RollbackFailed(format!("{failure}; {e}")),
        };
        let artifact = roll_artifact(artifact);
        let ops = MeshTarget {
            target: &t,
            artifact: &artifact,
            ctx: &self.ctx,
        };
        system_lifecycle::target_roll::restore(&ops, from, failure).await
    }
}
