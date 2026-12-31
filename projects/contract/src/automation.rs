use crate::network::ItemProvider;
use crate::provider_registry::ProviderRegistry;

pub const AUTOMATION_DOMAIN: &str = "automation";

#[orca_macros::object(
    args,
    copy,
    eq,
    default,
    rename_all = "kebab-case",
    description = "What an automation does when it triggers while a run is still going."
)]
pub enum AutomationMode {
    #[default]
    Single,
    Restart,
    Queued,
    Parallel,
    #[orca(other)]
    Unknown,
}

#[orca_macros::object(
    eq,
    description = "An automation: when it runs, what it checks and what it does, kept by an automation provider.",
    patch(
        name = AutomationChanges,
        description = "The automation fields to set; an omitted field is left as it is."
    ),
    settings(name = AutomationSettings, description = "An automation's description, state, mode and definition."),
    draft(
        name = AutomationDraft,
        description = "A new automation: its name, whether it is on, and its definition."
    ),
)]
pub struct Automation {
    #[orca(
        default,
        skip_if = "String::is_empty",
        description = "The automation's unique name.",
        required(trim),
        patch(only, trim, description = "A new name.")
    )]
    pub name: String,
    #[orca(
        optional,
        patch(
            clear_empty,
            trim,
            description = "The description; an empty value removes it."
        )
    )]
    pub description: Option<String>,
    #[orca(default, description = "An automation that is off never runs.", patch)]
    pub enabled: bool,
    #[orca(default, patch)]
    pub mode: AutomationMode,
    #[orca(
        default,
        description = "The triggers, conditions and actions in the provider's own format.",
        patch(trim, description = "The definition in the provider's own format.")
    )]
    pub definition: String,
}

pub static AUTOMATIONS: ProviderRegistry<dyn ItemProvider<Item = Automation, Write = Automation>> =
    ProviderRegistry::empty();

#[cfg(feature = "in-process")]
pub(crate) fn register_automation(
    owner: &str,
    provider: crate::network::SharedSeam<Automation, Automation>,
) -> Result<(), crate::provider_registry::ProviderRegistryError> {
    AUTOMATIONS.register(owner, provider)
}

#[cfg(feature = "in-process")]
pub(crate) fn deregister_automation(name: &str) -> bool {
    AUTOMATIONS.deregister(name)
}
