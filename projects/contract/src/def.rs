use schemars::JsonSchema;
use serde::Serialize;
use serde::de::DeserializeOwned;

pub trait OrcaToolDef: Send + Sync + 'static {
    const ID: &'static str;
    const NAME: &'static str;
    const DESCRIPTION: &'static str;
    const REMOTE_OK: bool = false;
    const REQUIRED_ROLE: &'static str = "any";
    const REQUIRES_STEP_UP: bool = false;
    const REQUIRES_SECOND_FACTOR: bool = false;
    const SENSITIVE: bool = false;
    const DATA_MUTATION: bool = false;
    const CORE_PLANNED: bool = false;
    const RISK: crate::risk::Risk = crate::risk::Risk::Medium;
    const DRY_RUN_AWARE: bool = false;
    const REACHES: &'static [&'static str] = &[];
    const TOOL_CALLS: &'static [&'static str] = &[];
    const WAS: &'static [&'static str] = &[];
    const TOOL_CALLABLE: bool = false;
    const REMOTE_ADMIN: bool = false;
    const LOCAL_ONLY: bool = false;

    type Args: DeserializeOwned + Serialize + JsonSchema + Send;
    type Output: Serialize + DeserializeOwned + JsonSchema + Send + 'static;

    const DRY_RUN_NEUTRALIZES: bool = false;

    fn neutralize_for_dry_run(_args: &mut Self::Args) {}

    #[must_use]
    fn preview(_dry_run: Self::Output) -> Option<crate::plan::ExecutionPlan> {
        None
    }

    const OWNER_SCOPE: Option<&'static str> = None;

    fn owned_target(_args: &Self::Args) -> Option<String> {
        None
    }
}

pub trait OwnedTarget {
    fn owned_target(&self) -> String;
}

pub trait OrcaOp: OrcaToolDef {
    const DOMAIN: &'static str;
    const VERB: &'static str;
}
