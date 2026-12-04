//! `system.refusal_detail` — the admin-only switch for whether authorization
//! refusals carry their reason to the caller.

use derive::orca_tool;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[derive(clap::Args, Serialize, Deserialize, JsonSchema, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct RefusalDetailArgs {
    /// Turn refusal detail on (`true`) or off (`false`). Omit to read the
    /// current setting.
    #[arg(long)]
    pub enabled: Option<bool>,
}

#[derive(Serialize, Deserialize, JsonSchema, Debug)]
#[serde(rename_all = "camelCase")]
pub struct RefusalDetailOutput {
    pub enabled: bool,
}

/// Read or set whether refusals on this host include their reason. Off by
/// default and only possible in a development build; the reason always goes
/// to the audit log.
#[orca_tool(domain = "system", verb = "refusal_detail", role = "admin")]
async fn system_refusal_detail(
    args: RefusalDetailArgs,
    _ctx: &contract::ToolCtx,
) -> anyhow::Result<RefusalDetailOutput> {
    if let Some(enabled) = args.enabled {
        if enabled && !utils::refusal::development_build() {
            anyhow::bail!("refusal detail is only available in development builds");
        }
        utils::refusal::set_detail(enabled)?;
    }
    Ok(RefusalDetailOutput {
        enabled: utils::refusal::detail_enabled(),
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
