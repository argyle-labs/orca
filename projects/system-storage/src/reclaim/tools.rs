use contract::host_reclaim::{HostInventory, HostReclaimProvider, HostUsage};

use super::ProviderReclaim;
use super::policy::ReclaimPolicy;

#[orca::object(
    omit_empty,
    args,
    default,
    description = "Which host reclaim providers to ask."
)]
#[orca::object(eq, description = "A provider that could not answer.")]
pub struct ProviderError {
    pub provider: String,
    pub error: String,
}
