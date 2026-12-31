use contract::host_reclaim::{HostInventory, HostReclaimProvider, HostUsage};

use super::ProviderReclaim;
use super::policy::ReclaimPolicy;

#[orca::object(
    omit_empty,
    args,
    default,
    description = "Which host reclaim providers to ask."
)]
pub struct ProviderArgs {
    #[arg(long)]
    #[orca(description = "Ask only this provider. Omit to ask every provider on this host.")]
    pub provider: Option<String>,
}

#[orca::object(eq, description = "A provider that could not answer.")]
pub struct ProviderError {
    pub provider: String,
    pub error: String,
}

#[orca::object(no_clone)]
pub struct HostInventoryOutput {
    pub inventories: Vec<HostInventory>,
    #[orca(default, skip_if = "Vec::is_empty")]
    pub errors: Vec<ProviderError>,
}

#[orca::object(no_clone)]
pub struct HostUsageOutput {
    pub usage: Vec<HostUsage>,
    #[orca(default, skip_if = "Vec::is_empty")]
    pub errors: Vec<ProviderError>,
}

#[orca::object(no_clone)]
pub struct ReclaimOutput {
    pub policy: ReclaimPolicy,
    pub providers: Vec<ProviderReclaim>,
}

#[orca::object(omit_empty, args, default)]
pub struct ReclaimPolicyUpsertArgs {
    #[arg(long)]
    #[orca(
        description = "`fleet`, `class:<name>` or `member:<id>`; the most specific scope's policy applies whole. Defaults to this member."
    )]
    pub scope: Option<String>,
    #[command(flatten)]
    #[orca(flatten)]
    pub policy: ReclaimPolicy,
}

#[orca::object(omit_empty, no_clone)]
pub struct ReclaimPolicyUpsertOutput {
    pub scope: String,
    pub policy: ReclaimPolicy,
    pub warning: Option<String>,
}
