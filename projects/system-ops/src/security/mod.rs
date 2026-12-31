pub mod store;

use utils::id::Id;

pub const RESOLVED_RETENTION_DAYS_SETTING: &str = "security.findings.resolved_retention_days";
pub const MAX_RESOLVED_PER_UNIT_SETTING: &str = "security.findings.max_resolved_per_unit";

#[orca::object(args, no_clone, no_default)]
pub struct SecurityScanArgs {
    #[arg(long)]
    pub unit_id: Id,
    #[arg(long)]
    #[orca(optional)]
    pub scanner: Option<String>,
}

#[cfg(test)]
mod tests {

    fn verb(role: &str) -> utils::invocation_scope::CoreVerb {
        utils::invocation_scope::testing::verb(
            utils::invocation_scope::VerbCaller {
                user_id: "u".into(),
                username: "u".into(),
                role: role.into(),
                can_mutate: false,
            },
            "admin",
            utils::invocation_scope::VerbGates::NONE
                .core_planned(true)
                .local(true),
        )
    }
}
