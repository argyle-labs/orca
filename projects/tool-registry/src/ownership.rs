use anyhow::Result;

#[derive(Debug, Clone, Copy)]
pub struct OwnershipScope {
    pub scope: &'static str,
    pub owner_of: fn(&str) -> Result<Option<String>>,
}

inventory::collect!(OwnershipScope);

pub(crate) fn owner_of(scope: &str, target: &str) -> Result<Option<String>> {
    let Some(resolver) = inventory::iter::<OwnershipScope>
        .into_iter()
        .find(|s| s.scope == scope)
    else {
        return Err(contract::OrcaError::internal(format!(
            "no ownership resolver is registered for `{scope}`"
        ))
        .into());
    };
    (resolver.owner_of)(target)
}

pub(crate) fn not_owner(scope: &str, tool: &str) -> anyhow::Error {
    contract::OrcaError::forbidden(contract::refusal::deny(
        tool,
        "only its owner, signed in themselves, may act on it",
    ))
    .with_code(format!("{scope}.not_owner"))
    .into()
}

#[derive(Debug, Clone, Copy)]
pub struct MemberRoute {
    pub tool: &'static str,
    pub member_of: fn(&serde_json::Value) -> Option<String>,
}

inventory::collect!(MemberRoute);

#[must_use]
pub fn member_route(tool: &str) -> Option<&'static MemberRoute> {
    inventory::iter::<MemberRoute>
        .into_iter()
        .find(|route| route.tool == tool)
}
