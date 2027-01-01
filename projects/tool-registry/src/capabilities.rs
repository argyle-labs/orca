use std::collections::BTreeMap;

use crate::resource::rest_routes;
use crate::{CallerGrant, ToolRequirement, authorize};

#[orca_macros::object(
    eq,
    description = "One operation the caller may call, and the fresh factors it asks for first."
)]
pub struct OperationCapability {
    pub tool: String,
    #[orca(default)]
    pub step_up: bool,
    #[orca(default)]
    pub second_factor: bool,
}

#[orca_macros::object(
    eq,
    description = "The operations of one resource the caller's role may call."
)]
pub struct ResourceCapability {
    pub resource: String,
    pub operations: Vec<OperationCapability>,
}

#[must_use]
pub fn capabilities(caller: CallerGrant<'_>) -> Vec<ResourceCapability> {
    let mut by_resource: BTreeMap<&str, BTreeMap<&str, OperationCapability>> = BTreeMap::new();
    for route in rest_routes().filter(|route| {
        authorize(
            caller,
            ToolRequirement::new(route.role, route.data_mutation),
        )
    }) {
        by_resource
            .entry(route.resource)
            .or_default()
            .entry(route.tool)
            .or_insert_with(|| OperationCapability {
                tool: route.tool.to_owned(),
                step_up: route.needs.step_up,
                second_factor: route.needs.second_factor,
            });
    }
    by_resource
        .into_iter()
        .map(|(resource, operations)| ResourceCapability {
            resource: resource.to_owned(),
            operations: operations.into_values().collect(),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tools(role: &str) -> Vec<String> {
        capabilities(CallerGrant::new(role, false))
            .into_iter()
            .flat_map(|r| r.operations.into_iter().map(|op| op.tool))
            .collect()
    }

    #[test]
    fn a_reader_may_list_but_not_patch() {
        let read = tools("read-only");
        assert!(read.iter().any(|t| t == "lamp.list"));
        assert!(!read.iter().any(|t| t == "lamp.patch"));
    }

    #[test]
    fn an_admin_may_patch_and_sees_the_factors_it_needs() {
        let admin = capabilities(CallerGrant::new("admin", false));
        let bulb = admin
            .iter()
            .find(|r| r.resource == "bulb")
            .and_then(|r| r.operations.iter().find(|op| op.tool == "bulb.patch"));
        assert!(bulb.is_some_and(|op| op.step_up && op.second_factor));
    }

    #[test]
    fn every_capability_matches_what_the_route_enforces() {
        for role in ["any", "read-only", "user", "admin", "super-admin"] {
            let granted = tools(role);
            for route in rest_routes() {
                let allowed = authorize(
                    CallerGrant::new(role, false),
                    ToolRequirement::new(route.role, route.data_mutation),
                );
                assert_eq!(
                    granted.iter().any(|t| t == route.tool),
                    allowed,
                    "{role}: {}",
                    route.tool
                );
            }
        }
    }
}
