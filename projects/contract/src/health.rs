#[derive::orca_struct(
    copy,
    eq,
    default,
    description = "Operational health of a thing (container, service, host, …). Populated per the layered precedence rule documented on this module."
)]
#[orca(rename_all = "snake_case")]
pub enum Health {
    #[orca(description = "Working as intended — the native check or declared probe passes.")]
    Healthy,
    #[orca(description = "Coming up — inside its start-period / warm-up window, not yet Healthy.")]
    Starting,
    #[orca(description = "Working but impaired — some checks fail while it still serves.")]
    Degraded,
    #[orca(description = "Not working — the native check or declared probe fails.")]
    Unhealthy,
    #[default]
    #[orca(description = "The signal applies but has not yet been determined (no report yet).")]
    Unknown,
    #[orca(description = "No health signal applies — neither a native check nor a declared probe.")]
    NotApplicable,
}

impl Health {
    #[must_use]
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::Healthy => "healthy",
            Self::Starting => "starting",
            Self::Degraded => "degraded",
            Self::Unhealthy => "unhealthy",
            Self::Unknown => "unknown",
            Self::NotApplicable => "not_applicable",
        }
    }
}
