use crate::network::ItemProvider;
use crate::provider_registry::ProviderRegistry;

pub const AREA_DOMAIN: &str = "area";

#[orca_macros::object(
    args,
    copy,
    eq,
    ord,
    default,
    rename_all = "kebab-case",
    description = "Where an area sits in a home: the home, a floor of it, or a room on a floor."
)]
pub enum AreaKind {
    Home,
    Floor,
    #[default]
    Room,
    #[orca(other)]
    Unknown,
}

#[orca_macros::object(
    eq,
    description = "A place: a home, a floor or a room, inside its parent.",
    patch(
        name = AreaChanges,
        description = "The area fields to set; an omitted field is left as it is."
    ),
    settings(name = AreaSettings, description = "An area's kind and parent."),
    draft(
        name = AreaDraft,
        description = "A new area: its name, kind and the area it is in."
    ),
)]
pub struct Area {
    #[orca(
        default,
        skip_if = "String::is_empty",
        description = "The area's unique name.",
        required(trim),
        patch(only, trim, description = "A new name; areas inside it follow it.")
    )]
    pub name: String,
    #[orca(default, patch)]
    pub kind: AreaKind,
    #[orca(
        optional,
        description = "The name of the area this one is in; unset for a home.",
        patch(
            clear_empty,
            trim,
            description = "The id or name of the parent; an empty value removes it."
        )
    )]
    #[schemars(extend("x-orca-ref" = "area"))]
    pub parent: Option<String>,
}

pub static AREAS: ProviderRegistry<dyn ItemProvider<Item = Area, Write = Area>> =
    ProviderRegistry::empty();

#[cfg(feature = "in-process")]
pub(crate) fn register_area(
    owner: &str,
    provider: crate::network::SharedSeam<Area, Area>,
) -> Result<(), crate::provider_registry::ProviderRegistryError> {
    AREAS.register(owner, provider)
}

#[cfg(feature = "in-process")]
pub(crate) fn deregister_area(name: &str) -> bool {
    AREAS.deregister(name)
}
