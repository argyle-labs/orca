//! `system.refusal_detail` — the admin-only switch for whether authorization
//! refusals carry their reason to the caller.

use derive_tool::orca_tool;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[derive::orca_struct(args)]
#[serde(rename_all = "camelCase", default)]
#[derive(Clone, Copy, Debug)]
pub struct RefusalDetailArgs {
    #[arg(long)]
    #[orca(
        description = "Turn refusal detail on (`true`) or off (`false`). Omit to read the current setting."
    )]
    pub enabled: Option<bool>,
}

#[derive(Clone, Copy, Serialize, Deserialize, JsonSchema, Debug)]
#[serde(rename_all = "camelCase")]
pub struct RefusalDetailOutput {
    pub enabled: bool,
}

#[orca_tool(
    id = "a39f758a-f1d7-7596-a450-8c89e4964733",
    domain = "system",
    verb = "refusal_detail",
    role = "admin",
    description = "Read or set whether refusals on this host include their reason. Off by default and only possible in a development build; the reason always goes to the audit log."
)]
fn system_refusal_detail(
    args: RefusalDetailArgs,
    _ctx: &contract::ToolCtx,
) -> anyhow::Result<RefusalDetailOutput> {
    if let Some(enabled) = args.enabled {
        if enabled && !contract::refusal::development_build() {
            anyhow::bail!("refusal detail is only available in development builds");
        }
        contract::refusal::set_detail(enabled)?;
    }
    Ok(RefusalDetailOutput {
        enabled: contract::refusal::detail_enabled(),
    })
}

#[cfg(test)]
mod tests {
    #[test]
    fn refusal_detail_is_admin_only() {
        assert_eq!(
            dispatch::required_role("system.refusal_detail"),
            Some("admin")
        );
        assert!(!dispatch::tool_roles::is_data_mutation(
            "system.refusal_detail"
        ));
    }
}
