use std::sync::Arc;

use crate::workload::{Workload, WorkloadKey, WorkloadKind};
use container_runtime::{
    HardenOutcome, HardenRequest, HardeningChange, RuntimeAdapter, RuntimeKind,
};
use contract::api::Mutation;
use contract::plan::{ExecutionPlan, PlannedChange};
use contract::resource::{SubResource, SubResourceDecl};
use contract::{OrcaError, ToolCtx};
use mesh::MeshInstance;
use mesh::systems::SystemKey;
use orca::tool_registry::resource::{PostArgs, SubPostTool};
use utils::BoxFuture;

use containers::hardening::{
    HardenWorkloadArgs, MigrateRuntimeArgs, MigrationStepKind, RuntimeMigrationPlan,
    RuntimeMigrationStep, migration_plan,
};
use containers::hardening_live::{HostIdentity, collect};

#[orca::object(
    eq,
    default,
    description = "What an approved hardening change did on each step."
)]
pub struct HardeningApplied {
    #[orca(default)]
    pub steps: Vec<HardenOutcome>,
}

fn adapter_for(runtime: RuntimeKind) -> anyhow::Result<Arc<dyn RuntimeAdapter>> {
    containers::registered_adapters()
        .into_iter()
        .find(|a| a.kind() == runtime)
        .ok_or_else(|| {
            OrcaError::unavailable(format!(
                "no {} runtime is registered on this system",
                runtime.as_str()
            ))
            .into()
        })
}

const fn runtime_of(kind: WorkloadKind) -> Option<RuntimeKind> {
    match kind {
        WorkloadKind::Docker => Some(RuntimeKind::Docker),
        WorkloadKind::Podman => Some(RuntimeKind::Podman),
        WorkloadKind::Machine
        | WorkloadKind::Vm
        | WorkloadKind::Lxc
        | WorkloadKind::Cloud
        | WorkloadKind::External
        | WorkloadKind::Runner
        | WorkloadKind::Agent
        | WorkloadKind::Unknown => None,
    }
}

fn is_local(host: &str) -> bool {
    let local = system::host_identity::hostname();
    let short = |h: &str| h.split('.').next().unwrap_or(h).to_ascii_lowercase();
    host.is_empty() || short(host) == short(local)
}

fn plan_of<T>(
    tool: &str,
    args: utils::json::UpstreamJson,
    summary: String,
    changes: Vec<PlannedChange>,
) -> Mutation<T> {
    Mutation::Plan {
        plan: Box::new(ExecutionPlan::generic(tool, args.into()).detailed(summary, changes)),
    }
}

fn with_id(id: &str, body: &impl serde::Serialize) -> utils::json::UpstreamJson {
    let mut args = serde_json::to_value(body).unwrap_or_default();
    if let Some(fields) = args.as_object_mut() {
        fields.insert("id".to_owned(), id.into());
    }
    args
}

#[orca::object(plain, sub_of = "workloads/harden", step_up, on_system)]
#[derive(Debug, Clone, Copy)]
pub struct WorkloadHarden;

impl SubResource for WorkloadHarden {
    type Of = Workload;
    type Body = HardenWorkloadArgs;
    type Output = HardeningApplied;
    const REQUIRED_ROLE: &'static str = "super-admin";
    const REVEALS: bool = false;

    fn post(
        key: WorkloadKey,
        body: HardenWorkloadArgs,
        ctx: &ToolCtx,
    ) -> BoxFuture<'_, anyhow::Result<Mutation<HardeningApplied>>> {
        Box::pin(async move {
            let id = key.id.to_string();
            let target = crate::workload::exec_target(&id).await?;
            if !is_local(&target.host) {
                let node = target.host.clone();
                return orca::tool_registry::cli::exec_remote::<SubPostTool<Self>>(
                    &node,
                    PostArgs { key, body },
                    ctx,
                )
                .await;
            }
            let runtime = runtime_of(target.kind).ok_or_else(|| {
                OrcaError::invalid(format!(
                    "a {:?} workload has no container runtime to harden",
                    target.kind
                ))
            })?;
            if body.change == HardeningChange::StopRootDaemon {
                return Err(OrcaError::invalid_field(
                    "change",
                    "stopping a root daemon is a step of `systems.migrate-runtime`",
                ));
            }
            if ctx.dry_run() {
                let subject = body
                    .target
                    .as_deref()
                    .map_or_else(|| id.clone(), |t| format!("{id}:{t}"));
                return Ok(plan_of(
                    Self::TOOL.name,
                    with_id(&id, &body),
                    format!(
                        "{} would apply {} on {}",
                        id,
                        body.change.as_str(),
                        target.host
                    ),
                    vec![PlannedChange::new(
                        format!("workloads/{subject}"),
                        body.change.as_str(),
                    )],
                ));
            }
            let outcome = adapter_for(runtime)?
                .harden(&HardenRequest {
                    id: Some(target.native_id),
                    change: body.change,
                    target: body.target,
                    source_path: body.source_path,
                })
                .await?;
            tracing::info!(target: "audit", caller = %ctx.audit_actor(), workload = %id, change = body.change.as_str(), "workload hardened");
            Ok(Mutation::Applied {
                value: HardeningApplied {
                    steps: vec![outcome],
                },
            })
        })
    }
}

fn step_request(step: &RuntimeMigrationStep, ids: &[(String, String)]) -> Option<HardenRequest> {
    let change = match step.kind {
        MigrationStepKind::Inventory => return None,
        MigrationStepKind::ConvertWorkload => HardeningChange::ConvertToRootlessPodman,
        MigrationStepKind::StopRootDaemon => HardeningChange::StopRootDaemon,
    };
    let id = step.workload.as_ref().and_then(|w| {
        ids.iter()
            .find(|(name, _)| name == w)
            .map(|(_, id)| id.clone())
    });
    if step.kind == MigrationStepKind::ConvertWorkload && id.is_none() {
        return None;
    }
    Some(HardenRequest {
        id,
        change,
        target: None,
        source_path: None,
    })
}

#[must_use]
pub fn migration_requests(
    plan: &RuntimeMigrationPlan,
    ids: &[(String, String)],
) -> Vec<HardenRequest> {
    plan.steps
        .iter()
        .filter_map(|s| step_request(s, ids))
        .collect()
}

#[orca::object(plain, sub_of = "systems/migrate-runtime", step_up)]
#[derive(Debug, Clone, Copy)]
pub struct SystemMigrateRuntime;

impl SubResource for SystemMigrateRuntime {
    type Of = MeshInstance;
    type Body = MigrateRuntimeArgs;
    type Output = HardeningApplied;
    const REQUIRED_ROLE: &'static str = "super-admin";
    const REVEALS: bool = false;

    fn post(
        key: SystemKey,
        body: MigrateRuntimeArgs,
        ctx: &ToolCtx,
    ) -> BoxFuture<'_, anyhow::Result<Mutation<HardeningApplied>>> {
        Box::pin(async move {
            let host = HostIdentity::local()?;
            if key.id.as_str() != host.system_id {
                let node = key.id.as_str().to_owned();
                return orca::tool_registry::cli::exec_remote::<SubPostTool<Self>>(
                    &node,
                    PostArgs { key, body },
                    ctx,
                )
                .await;
            }
            let live = collect(&host, &containers::registered_adapters()).await;
            let daemon = live
                .inventory
                .daemons
                .iter()
                .find(|d| d.runtime == body.runtime && d.runs_as_root)
                .ok_or_else(|| {
                    OrcaError::invalid_field(
                        "runtime",
                        format!(
                            "no rootful {} daemon runs on {}",
                            body.runtime.as_str(),
                            host.hostname
                        ),
                    )
                })?;
            let plan = migration_plan(daemon, &live.inventory);
            if ctx.dry_run() {
                let changes = plan
                    .steps
                    .iter()
                    .map(|s| {
                        let subject = s.workload.as_deref().unwrap_or(&host.hostname);
                        PlannedChange::new(
                            format!("systems/{}/{subject}", host.system_id),
                            s.kind.as_str(),
                        )
                    })
                    .collect();
                return Ok(plan_of(
                    Self::TOOL.name,
                    with_id(&host.system_id, &body),
                    format!(
                        "{} would migrate off its rootful {} daemon in {} steps",
                        host.hostname,
                        body.runtime.as_str(),
                        plan.steps.len()
                    ),
                    changes,
                ));
            }
            let ids: Vec<(String, String)> = live
                .inventory
                .workloads
                .iter()
                .filter(|w| w.runtime == body.runtime)
                .map(|w| (w.workload.clone(), w.id.clone()))
                .collect();
            let adapter = adapter_for(body.runtime)?;
            let mut steps = Vec::new();
            for req in migration_requests(&plan, &ids) {
                steps.push(adapter.harden(&req).await?);
            }
            tracing::info!(target: "audit", caller = %ctx.audit_actor(), system = %host.system_id, runtime = body.runtime.as_str(), "runtime migrated");
            Ok(Mutation::Applied {
                value: HardeningApplied { steps },
            })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_migration_converts_each_known_workload_then_stops_the_daemon() {
        let plan = RuntimeMigrationPlan {
            system: "baldur".into(),
            from: RuntimeKind::Docker,
            steps: vec![
                RuntimeMigrationStep {
                    kind: MigrationStepKind::Inventory,
                    workload: None,
                },
                RuntimeMigrationStep {
                    kind: MigrationStepKind::ConvertWorkload,
                    workload: Some("radarr".into()),
                },
                RuntimeMigrationStep {
                    kind: MigrationStepKind::ConvertWorkload,
                    workload: Some("gone".into()),
                },
                RuntimeMigrationStep {
                    kind: MigrationStepKind::StopRootDaemon,
                    workload: None,
                },
            ],
        };
        let reqs = migration_requests(&plan, &[("radarr".into(), "c-radarr".into())]);
        let got: Vec<(Option<&str>, HardeningChange)> =
            reqs.iter().map(|r| (r.id.as_deref(), r.change)).collect();
        assert_eq!(
            got,
            [
                (Some("c-radarr"), HardeningChange::ConvertToRootlessPodman),
                (None, HardeningChange::StopRootDaemon),
            ]
        );
    }

    #[test]
    fn only_docker_and_podman_workloads_have_a_runtime() {
        assert_eq!(runtime_of(WorkloadKind::Podman), Some(RuntimeKind::Podman));
        assert_eq!(runtime_of(WorkloadKind::Lxc), None);
    }
}
