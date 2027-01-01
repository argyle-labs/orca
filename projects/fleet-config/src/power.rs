use crate::common::{CredentialDecl, HostLabel, Slug};

#[orca_macros::object(eq, rename_all = "snake_case")]
#[orca(deny_unknown)]
pub struct Nut {
    pub mode: String,
    pub credential: CredentialDecl,
}

#[orca_macros::object(eq, rename_all = "snake_case")]
#[orca(deny_unknown)]
pub struct LowBattery {
    #[orca(optional)]
    pub charge: Option<String>,
    #[orca(optional)]
    pub runtime: Option<String>,
}

#[orca_macros::object(eq, rename_all = "snake_case")]
#[orca(deny_unknown)]
pub struct UpsPolicy {
    pub on_battery_after: String,
    pub low_battery: LowBattery,
    #[orca(optional)]
    pub power_off_ups: Option<bool>,
}

#[orca_macros::object(eq, rename_all = "snake_case")]
#[orca(deny_unknown)]
pub struct Ups {
    pub name: Slug,
    pub host: HostLabel,
    pub driver: String,
    #[orca(optional)]
    pub model: Option<String>,
    pub nut: Nut,
    #[orca(optional)]
    pub policy: Option<UpsPolicy>,
}

#[orca_macros::object(
    eq,
    rename_all = "snake_case",
    description = "`power/ups/<name>.toml`: one UPS. What it powers is derived from each system's `power.ups`."
)]
#[orca(deny_unknown)]
pub struct UpsFile {
    pub ups: Ups,
}

#[orca_macros::object(eq, rename_all = "snake_case")]
#[orca(deny_unknown)]
pub struct ShutdownWave {
    pub name: Slug,
    pub timeout: String,
}

#[orca_macros::object(eq, rename_all = "snake_case")]
#[orca(deny_unknown)]
pub struct ShutdownWaves {
    pub wave: Vec<ShutdownWave>,
}

#[orca_macros::object(eq, rename_all = "snake_case")]
#[orca(deny_unknown)]
pub struct Startup {
    pub strategy: String,
    pub wait_for: String,
}

#[orca_macros::object(
    eq,
    rename_all = "snake_case",
    description = "`power/shutdown.toml`: shutdown waves in order, and the startup order. Wave membership is derived."
)]
#[orca(deny_unknown)]
pub struct ShutdownFile {
    pub shutdown: ShutdownWaves,
    #[orca(optional)]
    pub startup: Option<Startup>,
}
