mod erased;
pub mod ownership;
pub mod secret_args;

pub mod cli;

use std::marker::PhantomData;

pub use erased::{
    DispatchFn, ErasedTool, OpenApiToolRegistration, ToolDispatcher, ToolWrapper, carries_secret,
    dry_run_marked, dry_run_requested, manifest_json, parse_named_args, require_dry_run_marked,
    value_to_text, with_id,
};
#[cfg(any(test, feature = "testing"))]
pub use erased::{invalid_message, test_ctx};

use contract::config::DevMode;
use contract::roles::satisfies;

#[derive(
    Debug,
    Clone,
    Copy,
    Default,
    PartialEq,
    Eq,
    serde::Serialize,
    serde::Deserialize,
    schemars::JsonSchema,
    clap::Args,
)]
#[serde(deny_unknown_fields)]
pub struct NoArgs {}

#[derive(Debug, Clone, Copy)]
pub struct ToolRegistration {
    pub name: &'static str,
    pub dev_only: bool,
    pub make_erased: fn() -> Box<dyn ErasedTool>,
}

impl ToolRegistration {
    #[must_use]
    pub const fn of<T: contract::OrcaTool>() -> Self {
        Self {
            name: T::NAME,
            dev_only: T::DEV_ONLY,
            make_erased: make_erased::<T>,
        }
    }

    #[must_use]
    pub const fn admitted_in(&self, mode: DevMode) -> bool {
        !self.dev_only || mode.is_on()
    }
}

fn make_erased<T: contract::OrcaTool>() -> Box<dyn ErasedTool> {
    Box::new(ToolWrapper::<T>(PhantomData))
}

inventory::collect!(ToolRegistration);

#[must_use]
pub const fn second_factor_missing(requires_second_factor: bool, ctx: &contract::ToolCtx) -> bool {
    requires_second_factor && !ctx.owner_cli() && !ctx.second_factor()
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

static SURFACE_DEV_MODE: std::sync::OnceLock<DevMode> = std::sync::OnceLock::new();
static TOOLS: std::sync::OnceLock<Vec<Box<dyn ErasedTool>>> = std::sync::OnceLock::new();

pub fn install_dev_mode(mode: DevMode) {
    if TOOLS.get().is_some() && surface_dev_mode() != mode {
        tracing::warn!(?mode, "tool set already built; dev mode install ignored");
    }
    if SURFACE_DEV_MODE.set(mode).is_err() && surface_dev_mode() != mode {
        tracing::warn!(
            ?mode,
            "dev mode already installed; ignoring a different value"
        );
    }
}

#[must_use]
pub fn surface_dev_mode() -> DevMode {
    SURFACE_DEV_MODE.get().copied().unwrap_or_default()
}

#[must_use]
pub fn tool_set(mode: DevMode) -> Vec<&'static ToolRegistration> {
    let mut seen = std::collections::HashSet::new();
    inventory::iter::<ToolRegistration>
        .into_iter()
        .filter(|entry| entry.admitted_in(mode) && seen.insert(entry.name))
        .collect()
}

fn dev_only_names() -> &'static std::collections::HashSet<&'static str> {
    static NAMES: std::sync::OnceLock<std::collections::HashSet<&'static str>> =
        std::sync::OnceLock::new();
    NAMES.get_or_init(|| {
        inventory::iter::<ToolRegistration>
            .into_iter()
            .filter(|entry| entry.dev_only)
            .map(|entry| entry.name)
            .collect()
    })
}

#[must_use]
pub fn withheld(name: &str) -> bool {
    !surface_dev_mode().is_on() && dev_only_names().contains(name)
}

pub fn registered_tools() -> &'static [Box<dyn ErasedTool>] {
    TOOLS.get_or_init(|| {
        tool_set(surface_dev_mode())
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
