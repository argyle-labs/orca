use hosts::host_capabilities::HostCapability;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone)]
#[serde(rename_all = "camelCase")]
#[schemars(
    description = "Flat, JsonSchema-friendly projection of [`HostCapability`]. `state` is a string at the boundary so consumers (UI / scripts) can match on the literal values without depending on an enum type, mirroring the `runtime` field on `containers.unhold` / `containers.unwedge`."
)]
pub struct CapabilityRow {
    pub provider: String,
    #[schemars(description = "`available` | `absent` | `disabled`.")]
    pub state: String,
    #[schemars(
        description = "Unix epoch seconds when the row was last written. Advances on probe, disable, and enable."
    )]
    pub last_probed: i64,
    #[schemars(
        description = "Failure reason (Absent) or operator-supplied note (Disabled). `None` when Available."
    )]
    pub reason: Option<String>,
    #[schemars(description = "Version string when Available (e.g. docker server version).")]
    pub detail: Option<String>,
}

impl From<HostCapability> for CapabilityRow {
    fn from(r: HostCapability) -> Self {
        Self {
            provider: r.provider,
            state: r.state.as_str().to_owned(),
            last_probed: r.last_probed,
            reason: r.reason,
            detail: r.detail,
        }
    }
}

#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone)]
#[serde(rename_all = "camelCase")]
#[schemars(
    description = "Read shape for `system.detail{view=capabilities}`: every provider this host has ever probed or had set by an operator. Empty before the first daemon startup probe runs."
)]
pub struct CapabilityListOutput {
    pub capabilities: Vec<CapabilityRow>,
}
