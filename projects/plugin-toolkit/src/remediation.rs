pub use contract::{
    Blocked, Completion, CompletionInput, FollowUpCall, ManualStep, ManualSteps, MissingAccess,
    Remediation, SaveTarget,
};

pub fn blocked(
    reason_code: impl Into<contract::ErrorCode>,
    detail: impl Into<String>,
    remediation: impl Into<Remediation>,
) -> anyhow::Error {
    contract::OrcaError::blocked(reason_code, detail, remediation).into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blocked_error_downcasts_to_orca_error_with_steps() {
        let e = blocked(
            "x.off",
            "off",
            ManualSteps::new("no API")
                .step("Enable", "in the UI")
                .command("x enable")
                .verify("x status"),
        );
        let oe = e.downcast_ref::<contract::OrcaError>().unwrap();
        assert_eq!(oe.code.as_deref(), Some("x.off"));
        let first_step = oe.remediation.as_deref().and_then(|r| match r {
            Remediation::Manual(m) => m.steps.first(),
            Remediation::Automatic { .. } => None,
        });
        assert_eq!(
            first_step.and_then(|s| s.command.as_deref()),
            Some("x enable")
        );
        assert_eq!(
            first_step.and_then(|s| s.verify.as_deref()),
            Some("x status")
        );
    }
}
