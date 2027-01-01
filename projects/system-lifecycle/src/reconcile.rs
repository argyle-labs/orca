use std::collections::BTreeSet;
use std::sync::RwLock;

use anyhow::Result;
use contract::ToolCtx;
use contract::api::Singleton;
use contract::resource::{SubResource, SubResourceDecl};
use mesh::systems::SystemKey;
use mesh::{MeshInstance, SystemState};
use notifications::dismissable::{Fix, RaiseInput, Severity};
use system::remediation::RemediationPolicy;
use utils::sync::RwLockExt;

use crate::commands::{SystemUpdateArgs, SystemsUpdate};

pub const SOURCE: &str = "systems.reconcile";

static RAISED: RwLock<BTreeSet<String>> = RwLock::new(BTreeSet::new());

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ReconcileProblem {
    Unreachable,
    Stale,
    UpdateAvailable,
}

impl ReconcileProblem {
    const fn token(self) -> &'static str {
        match self {
            Self::Unreachable => "unreachable",
            Self::Stale => "stale",
            Self::UpdateAvailable => "update_available",
        }
    }

    const fn action(self) -> &'static str {
        match self {
            Self::Unreachable => mesh::power::actions::Wake::TOOL.name,
            Self::Stale => mesh::systems::Sync::TOOL.name,
            Self::UpdateAvailable => SystemsUpdate::TOOL.name,
        }
    }

    fn cause(self, s: &MeshInstance) -> String {
        match self {
            Self::Unreachable => format!(
                "{} did not answer its last probe; a magic packet to {} wakes it",
                s.label,
                s.wake_macs.join(", ")
            ),
            Self::Stale => format!(
                "{} has not been observed since {}; a sync from it refreshes the roster",
                s.label,
                s.last_seen_at
                    .map_or_else(|| "an unknown time".to_owned(), |at| at.to_rfc3339())
            ),
            Self::UpdateAvailable => format!(
                "{} runs {} and {} is out",
                s.label,
                s.version.as_deref().unwrap_or("an unknown version"),
                s.update_latest.as_deref().unwrap_or("a newer release")
            ),
        }
    }

    fn title(self, s: &MeshInstance) -> String {
        match self {
            Self::Unreachable => format!("{} is unreachable", s.label),
            Self::Stale => format!("{} is stale", s.label),
            Self::UpdateAvailable => format!("{} has an update", s.label),
        }
    }
}

fn problems(s: &MeshInstance) -> Vec<ReconcileProblem> {
    let mut out = Vec::new();
    match s.state {
        SystemState::Unreachable if !s.wake_macs.is_empty() => {
            out.push(ReconcileProblem::Unreachable);
        }
        SystemState::Stale => out.push(ReconcileProblem::Stale),
        SystemState::Up | SystemState::Asleep | SystemState::Busy | SystemState::Unreachable => {}
    }
    if s.update_available && s.pinned_to.is_none() {
        out.push(ReconcileProblem::UpdateAvailable);
    }
    out
}

fn key(problem: ReconcileProblem, s: &MeshInstance) -> String {
    format!("{SOURCE}.{}:{}", problem.token(), s.id)
}

fn raise(problem: ReconcileProblem, s: &MeshInstance) -> Result<()> {
    notifications::dismissable::raise(&RaiseInput {
        key: key(problem, s),
        source: SOURCE.to_owned(),
        kind: String::new(),
        subject: s.id.clone(),
        source_ref: Some(s.id.clone()),
        severity: Severity::Warn,
        actionable: true,
        fix: Some(Fix {
            url: None,
            remediation: Some(contract::Remediation::Automatic {
                tool: problem.action().to_owned(),
                args: contract::JsonAny::default(),
            }),
        }),
        title: problem.title(s),
        body: Some(problem.cause(s)),
        user_id: None,
    })?;
    Ok(())
}

async fn apply(problem: ReconcileProblem, s: &MeshInstance, ctx: &ToolCtx) -> Result<()> {
    let key = SystemKey {
        id: s.id.parse()?,
        wipe: None,
    };
    match problem {
        ReconcileProblem::Unreachable => {
            mesh::power::actions::Wake::post(key, Singleton {}, ctx).await?;
        }
        ReconcileProblem::Stale => {
            mesh::systems::Sync::post(key, Singleton {}, ctx).await?;
        }
        ReconcileProblem::UpdateAvailable => {
            SystemsUpdate::post(key, SystemUpdateArgs::default(), ctx).await?;
        }
    }
    Ok(())
}

pub(crate) async fn tick() -> Result<()> {
    crate::mesh_firewall::reconcile().await;
    let ctx = contract::diagnostics::system_ctx()?;
    let policy: RemediationPolicy =
        db::pool::with_read_pooled_or_open(system::remediation::policy)?;
    let systems = mesh::collect_mesh_instances().await?.members;
    let mut raised = BTreeSet::new();
    for s in &systems {
        for problem in problems(s) {
            if policy.notifies() {
                raise(problem, s)?;
            }
            raised.insert(key(problem, s));
            if policy.acts()
                && let Err(e) = apply(problem, s, &ctx).await
            {
                tracing::warn!("[reconcile] {} on {}: {e:#}", problem.action(), s.label);
            }
        }
    }
    let before = std::mem::replace(&mut *RAISED.write_now(), raised.clone());
    for gone in before.difference(&raised) {
        if let Err(e) = notifications::dismissable::dismiss(gone) {
            tracing::warn!("[reconcile] clear {gone}: {e:#}");
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pinned_system_never_asks_for_its_update() {
        let mut s: MeshInstance = serde_json::from_value(serde_json::json!({
            "id": "a", "peerId": "a", "label": "a", "origin": "", "port": 1, "role": "system",
            "updateAvailable": true, "health": "up", "addresses": [], "reachableAddrs": [],
            "availableVersions": []
        }))
        .unwrap();
        assert_eq!(problems(&s), vec![ReconcileProblem::UpdateAvailable]);
        s.pinned_to = Some("1.0.0".into());
        assert!(problems(&s).is_empty());
    }

    #[test]
    fn every_problem_names_a_systems_action() {
        for p in [
            ReconcileProblem::Unreachable,
            ReconcileProblem::Stale,
            ReconcileProblem::UpdateAvailable,
        ] {
            assert!(p.action().starts_with("systems."), "{}", p.action());
        }
    }
}
