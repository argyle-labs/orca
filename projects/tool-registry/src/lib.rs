pub mod capabilities;
mod erased;
pub mod ownership;
pub mod secret_args;

pub mod cli;
pub mod federation;
pub mod resource;
pub mod views;

pub use ::contract;
pub use ::inventory;

use std::marker::PhantomData;

pub use erased::{
    DispatchFn, ErasedTool, OpenApiToolRegistration, ToolDispatcher, ToolWrapper, camel_case,
    carries_secret, dry_run_marked, dry_run_requested, manifest_json, parse_named_args,
    require_dry_run_marked, value_to_text, with_id,
};
#[cfg(any(test, feature = "testing"))]
pub use erased::{invalid_message, test_ctx};

use contract::roles::satisfies;

#[orca_macros::object(args, copy, eq, default, verbatim)]
pub struct NoArgs {}

#[derive(Debug, Clone, Copy)]
pub struct ToolRegistration {
    pub name: &'static str,
    pub make_erased: fn() -> Box<dyn ErasedTool>,
}

impl ToolRegistration {
    #[must_use]
    pub const fn of<T: contract::OrcaTool>() -> Self {
        Self {
            name: T::NAME,
            make_erased: make_erased::<T>,
        }
    }
}

fn make_erased<T: contract::OrcaTool>() -> Box<dyn ErasedTool> {
    Box::new(ToolWrapper::<T>(PhantomData))
}

inventory::collect!(ToolRegistration);

#[orca_macros::object(serialize_only, no_schema, copy, eq, default)]
pub struct Needs {
    #[orca(rename = "x-orca-step-up", default, skip_if = "std::ops::Not::not")]
    pub step_up: bool,
    #[orca(
        rename = "x-orca-second-factor",
        default,
        skip_if = "std::ops::Not::not"
    )]
    pub second_factor: bool,
}

impl Needs {
    #[must_use]
    pub const fn of<T: contract::OrcaToolDef>() -> Self {
        Self {
            step_up: T::REQUIRES_STEP_UP,
            second_factor: T::REQUIRES_SECOND_FACTOR,
        }
    }
}

pub fn require_relayable<T: contract::OrcaToolDef>() -> anyhow::Result<()> {
    let refusal = if !T::REMOTE_OK {
        "it runs only on the system it is called on"
    } else if T::REQUIRES_STEP_UP || T::REQUIRES_SECOND_FACTOR {
        "it needs a proof another system cannot check; sign in to that system and run it there"
    } else {
        return Ok(());
    };
    Err(
        contract::OrcaError::forbidden(format!("{} was not sent: {refusal}", T::NAME))
            .with_code(contract::ErrorCode::ToolLocalOnly)
            .into(),
    )
}

#[must_use]
pub fn missing_factor(needs: Needs, ctx: &contract::ToolCtx) -> Option<MissingFactor> {
    CallerView::of(ctx).missing_factor(needs)
}

#[derive(Debug, Clone, Default)]
pub struct CallerView {
    pub identity: Option<contract::CallerIdentity>,
    pub owner_cli: bool,
    pub fresh: Needs,
}

impl CallerView {
    #[must_use]
    pub fn of(ctx: &contract::ToolCtx) -> Self {
        let bound = !ctx.has_no_role();
        Self {
            identity: ctx.relay_caller().filter(|_| bound),
            owner_cli: bound && ctx.owner_cli(),
            fresh: Needs {
                step_up: ctx.step_up(),
                second_factor: ctx.second_factor(),
            },
        }
    }

    #[must_use]
    pub fn with_role(role: Option<&str>, can_mutate: bool) -> Self {
        Self {
            identity: role.map(|role| contract::CallerIdentity {
                user_id: String::new(),
                username: String::new(),
                role: role.to_owned(),
                can_mutate,
                tool_domain: None,
            }),
            ..Self::default()
        }
    }

    const fn missing_factor(&self, needs: Needs) -> Option<MissingFactor> {
        if self.owner_cli {
            None
        } else if needs.step_up && !self.fresh.step_up {
            Some(MissingFactor::StepUp)
        } else if needs.second_factor && !self.fresh.second_factor {
            Some(MissingFactor::SecondFactor)
        } else {
            None
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MissingFactor {
    StepUp,
    SecondFactor,
}

impl MissingFactor {
    const fn detail(self) -> &'static str {
        match self {
            Self::StepUp => "this needs a fresh step-up: `POST /v1/sessions/current/step_up`",
            Self::SecondFactor => {
                "this needs a fresh second factor: `POST /v1/sessions/current/second_factor`"
            }
        }
    }

    fn remediation(self) -> contract::ManualSteps {
        match self {
            Self::StepUp => contract::ManualSteps::new("This needs you to confirm it is you").step(
                "Enter your password again",
                "Send it to `POST /v1/sessions/current/step_up`, then repeat what you did.",
            ),
            Self::SecondFactor => contract::ManualSteps::new("This needs your second factor").step(
                "Enter a code or use your passkey",
                "Send it to `POST /v1/sessions/current/second_factor`, then repeat what you did.",
            ),
        }
    }

    #[must_use]
    pub fn refusal(self, subject: &str) -> contract::OrcaError {
        contract::refusal::denied(subject, self.detail())
            .with_code(contract::ErrorCode::AuthForbidden)
            .with_remediation(self.remediation())
    }
}

pub type OwnerCheck<'a> = &'a dyn Fn(&contract::CallerIdentity) -> anyhow::Result<()>;

#[derive(Clone, Copy)]
pub struct CallNeeds<'a> {
    pub role: contract::roles::RoleName,
    pub data_mutation: bool,
    pub factors: Needs,
    pub owner: Option<OwnerCheck<'a>>,
}

impl std::fmt::Debug for CallNeeds<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CallNeeds")
            .field("role", &self.role)
            .field("data_mutation", &self.data_mutation)
            .field("factors", &self.factors)
            .field("owner", &self.owner.is_some())
            .finish()
    }
}

impl CallNeeds<'_> {
    #[must_use]
    pub const fn role(role: contract::roles::RoleName, data_mutation: bool) -> Self {
        Self {
            role,
            data_mutation,
            factors: Needs {
                step_up: false,
                second_factor: false,
            },
            owner: None,
        }
    }
}

pub fn authorize_call(name: &str, needs: CallNeeds<'_>, caller: &CallerView) -> anyhow::Result<()> {
    if needs.role != contract::roles::RoleName::Any {
        match &caller.identity {
            None if !caller.owner_cli => {
                return Err(contract::refusal::denied(
                    name,
                    &format!(
                        "requires role '{}'; a token with no resolvable user has no role",
                        needs.role
                    ),
                )
                .with_code(contract::ErrorCode::AuthForbidden)
                .into());
            }
            Some(identity)
                if !authorize(
                    CallerGrant::new(&identity.role, identity.can_mutate),
                    ToolRequirement::new(needs.role.as_str(), needs.data_mutation),
                ) =>
            {
                let Some(owner) = needs.owner else {
                    return Err(contract::refusal::denied(
                        name,
                        &format!(
                            "requires role '{}'; caller '{}' has '{}'",
                            needs.role, identity.username, identity.role
                        ),
                    )
                    .into());
                };
                owner(identity)?;
            }
            _ => {}
        }
    }
    if let Some(needed) = caller.missing_factor(needs.factors) {
        return Err(needed.refusal(name).into());
    }
    Ok(())
}

#[derive(Debug, Clone, Copy)]
pub struct CallerGrant<'a> {
    pub role: &'a str,
    pub can_mutate: bool,
}

impl<'a> CallerGrant<'a> {
    #[must_use]
    pub const fn new(role: &'a str, can_mutate: bool) -> Self {
        Self { role, can_mutate }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct ToolRequirement<'a> {
    pub role: &'a str,
    pub data_mutation: bool,
}

impl<'a> ToolRequirement<'a> {
    #[must_use]
    pub const fn new(role: &'a str, data_mutation: bool) -> Self {
        Self {
            role,
            data_mutation,
        }
    }
}

#[must_use]
pub fn authorize(caller: CallerGrant<'_>, required: ToolRequirement<'_>) -> bool {
    if satisfies(caller.role, required.role) {
        return true;
    }
    caller.can_mutate
        && required.data_mutation
        && required.role == "admin"
        && !caller.role.is_empty()
        && caller.role != "any"
}

pub static INVENTORY_DISPATCHER: ToolDispatcher = ToolDispatcher {
    init: || Ok(()),
    dispatch: dispatch_registered,
    post_local_daemon: cli::post_daemon,
    tool_manifest_json: registered_manifest_json,
};

static TOOLS: std::sync::OnceLock<Vec<Box<dyn ErasedTool>>> = std::sync::OnceLock::new();

#[must_use]
pub fn tool_set() -> Vec<&'static ToolRegistration> {
    let mut seen = std::collections::HashSet::new();
    inventory::iter::<ToolRegistration>
        .into_iter()
        .filter(|entry| seen.insert(entry.name))
        .collect()
}

pub fn registered_tools() -> &'static [Box<dyn ErasedTool>] {
    TOOLS.get_or_init(|| {
        tool_set()
            .into_iter()
            .map(|entry| (entry.make_erased)())
            .collect()
    })
}

#[must_use]
pub fn registered_manifest_json() -> String {
    manifest_json(registered_tools())
}

fn dispatch_registered<'a>(
    name: &'a str,
    args: contract::JsonAny,
    ctx: &'a contract::ToolCtx,
) -> futures::future::BoxFuture<'a, anyhow::Result<contract::JsonAny>> {
    Box::pin(async move {
        let tool = registered_tools()
            .iter()
            .find(|tool| tool.name() == name)
            .ok_or_else(|| anyhow::anyhow!("unknown tool: {name}"))?;
        tool.run_json(args.0, ctx).await.map(contract::JsonAny)
    })
}
