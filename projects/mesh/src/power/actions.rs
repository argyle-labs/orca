use std::sync::Arc;

use anyhow::Result;
use contract::api::{Mutation, Singleton};
use contract::paging::{Page, PageParams};
use contract::resource::{SubList, SubResource, SubResourceDecl};
use contract::{ManualSteps, OrcaError, ToolCtx};
use db::reachability::ReachState;
use orca::tool_registry::resource::SubListTool;
use utils::BoxFuture;

use super::provider::{self, ArmReport, NicWol, PowerProvider};
use super::{go_to_sleep, magic_packet, policy, record_armed_macs, unreadable_reason};
use crate::MeshInstance;
use crate::power_inspect_tools::PowerInspectOutput;
use crate::power_state;
use crate::systems::{SystemKey, applied, forward, is_local, on_system};

fn required_provider() -> Result<Arc<dyn PowerProvider>> {
    provider::provider().ok_or_else(|| anyhow::anyhow!("power control is not available on this OS"))
}

#[derive(Debug, Clone, Copy)]
pub struct Wake;

impl SubResource for Wake {
    type Of = MeshInstance;
    type Body = Singleton;
    type Output = magic_packet::WakeSent;

    fn post(
        key: SystemKey,
        _body: Singleton,
        ctx: &ToolCtx,
    ) -> BoxFuture<'_, Result<Mutation<magic_packet::WakeSent>>> {
        Box::pin(async move {
            let id = key.id.to_string();
            let awake = is_local(&key.id)
                || db::reachability::reachability(&id)
                    .is_some_and(|seen| seen.state == ReachState::Reachable);
            if awake {
                return Err(OrcaError::conflict(format!("`{id}` is already awake")).into());
            }
            let target = power_state::wake_target(&id)?.ok_or_else(|| {
                OrcaError::conflict(format!("orca knows no wake-on-LAN address for `{id}`"))
                    .with_remediation(
                        ManualSteps::new("The system never told orca how to wake it").step(
                            "Arm wake-on-LAN on it",
                            "While it is awake, run its Arm action; it records its address the next time it sleeps.",
                        ),
                    )
            })?;
            let summary = format!("a magic packet would be sent to wake {id}");
            applied(Self::TOOL.name, &key.id, summary, ctx, async move {
                tokio::task::spawn_blocking(move || {
                    magic_packet::send_wake(
                        &target,
                        &magic_packet::local_nets(),
                        &magic_packet::UdpBroadcast,
                    )
                })
                .await?
            })
            .await
        })
    }
}

#[derive(Debug, Clone, Copy)]
pub struct ForgetAsleep;

impl SubResource for ForgetAsleep {
    type Of = MeshInstance;
    type Body = Singleton;
    type Output = Singleton;

    fn post(
        key: SystemKey,
        _body: Singleton,
        ctx: &ToolCtx,
    ) -> BoxFuture<'_, Result<Mutation<Singleton>>> {
        Box::pin(async move {
            let summary = format!("{} would no longer be treated as asleep", key.id);
            let id = key.id.to_string();
            applied(Self::TOOL.name, &key.id, summary, ctx, async move {
                power_state::forget(&id)?;
                Ok(Singleton {})
            })
            .await
        })
    }
}

#[orca::object(
    omit_empty,
    args,
    default,
    description = "Arm wake-on-LAN for magic packets only."
)]
pub struct ArmBody {
    #[arg(long)]
    #[orca(
        optional,
        description = "Only this interface; every wired interface when omitted."
    )]
    pub iface: Option<String>,
}

#[derive(Debug, Clone, Copy)]
pub struct Arm;

impl SubResource for Arm {
    type Of = MeshInstance;
    type Body = ArmBody;
    type Output = Vec<ArmReport>;

    fn post(
        key: SystemKey,
        body: ArmBody,
        ctx: &ToolCtx,
    ) -> BoxFuture<'_, Result<Mutation<Vec<ArmReport>>>> {
        Box::pin(async move {
            let summary = format!("wake-on-LAN would be armed on {}", key.id);
            let iface = body.iface.clone();
            on_system::<Self>(key, &body, summary, ctx, async move {
                let reports = required_provider()?.arm_wol(iface.as_deref()).await?;
                record_armed_macs(&reports)?;
                Ok(reports)
            })
            .await
        })
    }
}

#[orca::object(
    args,
    copy,
    default,
    description = "Suspend a system after telling every member."
)]
pub struct SleepBody {
    #[arg(long)]
    #[orca(description = "Sleep even when no member could wake this system.")]
    pub force: bool,
}

#[derive(Debug, Clone, Copy)]
pub struct Sleep;

impl SubResource for Sleep {
    type Of = MeshInstance;
    type Body = SleepBody;
    type Output = super::PowerSleepOutput;

    fn post(
        key: SystemKey,
        body: SleepBody,
        ctx: &ToolCtx,
    ) -> BoxFuture<'_, Result<Mutation<super::PowerSleepOutput>>> {
        Box::pin(async move {
            let summary = format!("{} would announce sleep and suspend", key.id);
            on_system::<Self>(key, body, summary, ctx, async move {
                go_to_sleep(required_provider()?.as_ref(), body.force).await
            })
            .await
        })
    }
}

#[orca::object(
    description = "A system's power: wake-on-LAN modes, its policy and what it can inspect."
)]
pub struct PowerReport {
    pub supported: bool,
    pub wol: Vec<NicWol>,
    #[orca(
        optional,
        description = "Interfaces whose mode is unknown; `null` when every mode was read."
    )]
    pub wol_unreadable_reason: Option<String>,
    pub policy: policy::ResolvedPolicy,
    pub inspect: PowerInspectOutput,
}

impl SubList for PowerReport {
    type Of = MeshInstance;
    type Item = Self;
    const READ_ROLE: &'static str = "read";

    fn list(key: SystemKey, page: PageParams, ctx: &ToolCtx) -> BoxFuture<'_, Result<Page<Self>>> {
        Box::pin(async move {
            if !is_local(&key.id) {
                let args = serde_json::json!({ "limit": page.limit, "cursor": page.cursor });
                return forward::<SubListTool<Self>>(&key.id, args, ctx).await;
            }
            let provider = provider::provider();
            let wol = match &provider {
                Some(p) => p.wol().await?,
                None => Vec::new(),
            };
            let report = Self {
                supported: provider.is_some(),
                wol_unreadable_reason: unreadable_reason(&wol),
                wol,
                policy: policy::resolve()?,
                inspect: crate::power_inspect_tools::inspect().await,
            };
            Ok(Page::from_slice(vec![report], &page))
        })
    }
}
