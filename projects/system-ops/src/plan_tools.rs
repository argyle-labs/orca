use derive_tool::orca_tool;
use dispatch::plan_store::PlanApplied;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[derive(Debug, clap::Args, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PlanApplyArgs {
    #[arg(long, help = "The `planId` a dry run returned.")]
    #[schemars(description = "The `planId` a dry run returned.")]
    pub plan_id: utils::id::Id,
    #[arg(
        long,
        help = "The phrase the plan's `confirmation` asks for, when it is `typed`."
    )]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "The phrase the plan's `confirmation` asks for, when it is `typed`.")]
    pub confirmation: Option<String>,
}

#[orca_tool(
    id = "7003bb97-93bd-7458-b4e0-0b43035e0bdb",
    domain = "plan",
    verb = "apply",
    role = "any",
    local_only = true,
    execute_gated = false,
    description = "Apply exactly the plan a dry run returned. The verb is planned again first and refused as `plan_stale` when it would now do something else; an unknown, expired or already applied plan is `plan_expired`, one with refusals is `plan_refused`, and a typed confirmation that does not match is `confirmation_mismatch`. The planned verb's own role gate applies."
)]
async fn plan_apply(args: PlanApplyArgs, ctx: &contract::ToolCtx) -> anyhow::Result<PlanApplied> {
    dispatch::plan_store::apply(&args.plan_id, args.confirmation.as_deref(), ctx).await
}
