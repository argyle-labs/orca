use derive_tool::orca_tool;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[derive::orca_struct(args)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
#[orca(
    description = "Whether orca's self-healing controllers may act automatically on this host.\n\nVariants order from most to least autonomous. `Default` is `Notify` (via `#[default]`, so the derived impl satisfies the workspace `derivable_impls` lint rather than a hand-written `impl Default`)."
)]
pub enum RemediationPolicy {
    #[value(name = "auto_fix")]
    #[orca(description = "Controller remediates automatically, silently.")]
    AutoFix,
    #[value(name = "auto_fix_notify")]
    #[orca(
        description = "Controller remediates automatically AND emits a notification of what was done."
    )]
    AutoFixNotify,
    #[value(name = "notify")]
    #[default]
    #[orca(
        description = "Controller does NOT act; emits a dismissable notification carrying the PROPOSED remediation action for user approval."
    )]
    Notify,
    #[value(name = "disabled")]
    #[orca(description = "Controller does not act and does not notify (silent).")]
    Disabled,
}

impl RemediationPolicy {
    #[must_use]
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::AutoFix => "auto_fix",
            Self::AutoFixNotify => "auto_fix_notify",
            Self::Notify => "notify",
            Self::Disabled => "disabled",
        }
    }

    #[must_use]
    pub const fn acts(&self) -> bool {
        matches!(self, Self::AutoFix | Self::AutoFixNotify)
    }

    #[must_use]
    pub const fn notifies(&self) -> bool {
        matches!(self, Self::Notify | Self::AutoFixNotify)
    }
}

impl std::str::FromStr for RemediationPolicy {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "auto_fix" => Ok(Self::AutoFix),
            "auto_fix_notify" => Ok(Self::AutoFixNotify),
            "notify" => Ok(Self::Notify),
            "disabled" => Ok(Self::Disabled),
            other => Err(format!("unknown remediation policy `{other}`")),
        }
    }
}

pub const POLICY_KEY: &str = "remediation.policy";

pub fn policy(conn: &db::Conn) -> anyhow::Result<RemediationPolicy> {
    Ok(db::settings::get(conn, POLICY_KEY)?
        .and_then(|v| v.parse().ok())
        .unwrap_or_default())
}

#[derive::orca_struct(args)]
#[derive(Clone, Copy, Debug)]
pub struct RemediationGetArgs {}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, JsonSchema)]
pub struct RemediationGetOutput {
    pub policy: RemediationPolicy,
}

#[orca_tool(
    id = "b7e71eb6-6728-7e9d-9709-e37a45822dee",
    domain = "system",
    verb = "remediation.get",
    remote_admin = true,
    tool_callable = true,
    description = "Report this host's self-heal remediation policy. Defaults to `notify` when the operator has not set one."
)]
fn remediation_get(
    _args: RemediationGetArgs,
    _ctx: &contract::ToolCtx,
) -> anyhow::Result<RemediationGetOutput> {
    let conn = db::open_default()?;
    Ok(RemediationGetOutput {
        policy: policy(&conn)?,
    })
}

#[derive(Clone, Copy, Debug, clap::Args, Serialize, Deserialize, JsonSchema)]
pub struct RemediationSetArgs {
    #[arg(long, value_enum)]
    #[schemars(description = "New remediation policy for this host.")]
    #[arg(help = "New remediation policy for this host")]
    pub policy: RemediationPolicy,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, JsonSchema)]
pub struct RemediationSetOutput {
    pub policy: RemediationPolicy,
}

#[orca_tool(
    id = "09eaeab6-0466-7df1-bf16-bf7a80790e72",
    domain = "system",
    verb = "remediation.set",
    description = "Set this host's self-heal remediation policy. Governs whether orca's self-healing controllers act automatically, propose the action for approval, or stay silent."
)]
fn remediation_set(
    args: RemediationSetArgs,
    _ctx: &contract::ToolCtx,
) -> anyhow::Result<RemediationSetOutput> {
    let conn = db::open_default()?;
    db::settings::set(&conn, POLICY_KEY, args.policy.as_str())?;
    Ok(RemediationSetOutput {
        policy: args.policy,
    })
}

#[must_use]
pub fn database_check(reason: &str, verify: &str) -> contract::Remediation {
    contract::ManualSteps::new(reason)
        .step(
            "Check this system's database",
            "it reports the database's health and schema version; restore the database from its last backup if it reports damage",
        )
        .command("orca db detail")
        .verify(verify)
        .into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_is_notify() {
        assert_eq!(RemediationPolicy::default(), RemediationPolicy::Notify);
    }

    #[test]
    fn acts_and_notifies_matrix() {
        assert!(RemediationPolicy::AutoFix.acts());
        assert!(!RemediationPolicy::AutoFix.notifies());
        assert!(RemediationPolicy::AutoFixNotify.acts());
        assert!(RemediationPolicy::AutoFixNotify.notifies());
        assert!(!RemediationPolicy::Notify.acts());
        assert!(RemediationPolicy::Notify.notifies());
        assert!(!RemediationPolicy::Disabled.acts());
        assert!(!RemediationPolicy::Disabled.notifies());
    }

    #[test]
    fn str_roundtrips() {
        for p in [
            RemediationPolicy::AutoFix,
            RemediationPolicy::AutoFixNotify,
            RemediationPolicy::Notify,
            RemediationPolicy::Disabled,
        ] {
            assert_eq!(p.as_str().parse::<RemediationPolicy>().unwrap(), p);
        }
        assert!("bogus".parse::<RemediationPolicy>().is_err());
    }

    #[test]
    fn serde_uses_snake_case() {
        assert_eq!(
            serde_json::to_string(&RemediationPolicy::AutoFixNotify).unwrap(),
            "\"auto_fix_notify\""
        );
    }

    #[test]
    fn policy_defaults_when_unset_and_roundtrips_through_settings() {
        let conn = db::testing::test_conn().unwrap();
        assert_eq!(policy(&conn).unwrap(), RemediationPolicy::Notify);
        db::settings::set(&conn, POLICY_KEY, RemediationPolicy::AutoFix.as_str()).unwrap();
        assert_eq!(policy(&conn).unwrap(), RemediationPolicy::AutoFix);
    }
}
