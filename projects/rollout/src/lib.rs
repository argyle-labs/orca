pub mod policy;
pub mod roster;
pub mod store;
pub mod tools;

fn validate_policy_source(source: &str) -> Vec<String> {
    policy::RolloutPolicy::parse(source)
        .err()
        .map(policy::PolicyErrors::into_vec)
        .unwrap_or_default()
}

inventory::submit! {
    config_source::fleet_docs::FleetDocument {
        file: policy::POLICY_FILE,
        validate: validate_policy_source,
    }
}
