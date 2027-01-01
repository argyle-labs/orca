use crate::network::ItemProvider;
use crate::provider_registry::ProviderRegistry;

pub const DEVICE_DOMAIN: &str = "device";

#[orca_macros::object(
    args,
    copy,
    eq,
    ord,
    default,
    rename_all = "kebab-case",
    description = "What sort of thing a device is."
)]
pub enum DeviceClass {
    Network,
    Client,
    Compute,
    Storage,
    Sensor,
    Light,
    Switch,
    Media,
    Peripheral,
    #[default]
    #[orca(other)]
    Unknown,
}

#[orca_macros::object(
    eq,
    description = "One device as a provider sees it. Reports sharing any identity are one device."
)]
pub struct DeviceReport {
    #[orca(
        description = "Stable identities, each `<scheme>:<value>`, e.g. `mac:aa:bb:cc:dd:ee:ff`, `serial:XYZ` or `<provider>:<its id>`."
    )]
    pub identities: Vec<String>,
    #[orca(optional)]
    pub name: Option<String>,
    #[orca(optional)]
    pub kind: Option<DeviceClass>,
    #[orca(optional)]
    pub manufacturer: Option<String>,
    #[orca(optional)]
    pub model: Option<String>,
    #[orca(optional)]
    pub mac: Option<String>,
    #[orca(optional)]
    pub ip: Option<String>,
    #[orca(
        optional,
        description = "The provider's name for the area the device is in."
    )]
    pub area: Option<String>,
}

pub static DEVICES: ProviderRegistry<dyn ItemProvider<Item = DeviceReport, Write = DeviceReport>> =
    ProviderRegistry::empty();

#[cfg(feature = "in-process")]
pub(crate) fn register_device(
    owner: &str,
    provider: crate::network::SharedSeam<DeviceReport, DeviceReport>,
) -> Result<(), crate::provider_registry::ProviderRegistryError> {
    DEVICES.register(owner, provider)
}

#[cfg(feature = "in-process")]
pub(crate) fn deregister_device(name: &str) -> bool {
    DEVICES.deregister(name)
}
