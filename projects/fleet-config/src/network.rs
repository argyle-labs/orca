use crate::common::{
    AllowTarget, CredentialDecl, InterfaceName, MacAddr, ManagedBy, PortName, RouteAddress,
    SecretRefDecl, Slug, Ssid, Vlan,
};

#[derive::orca_struct(copy, eq, rename_all = "kebab-case")]
pub enum NetworkKind {
    Vlan,
    Tunnel,
    Overlay,
}

#[derive::orca_struct(copy, eq, rename_all = "kebab-case")]
pub enum NetworkTrust {
    Trusted,
    Restricted,
    Isolated,
    Guest,
}

#[derive::orca_struct(copy, eq, rename_all = "kebab-case")]
pub enum Ipv4Mode {
    Static,
    Dhcp,
}

#[derive::orca_struct(copy, eq)]
pub enum Ipv6Mode {
    #[orca(rename = "slaac")]
    Slaac,
    #[orca(rename = "dhcpv6")]
    Dhcpv6,
    #[orca(rename = "slaac+dhcpv6")]
    SlaacDhcpv6,
    #[orca(rename = "static")]
    Static,
}

#[derive::orca_struct(eq, rename_all = "snake_case")]
#[orca(deny_unknown)]
pub struct Dhcp {
    pub server: String,
    #[orca(default)]
    pub range: Vec<String>,
    #[orca(optional)]
    pub lease: Option<String>,
}

#[derive::orca_struct(eq, rename_all = "snake_case")]
#[orca(deny_unknown)]
pub struct Ipv4 {
    #[orca(optional)]
    pub subnet: Option<String>,
    #[orca(optional)]
    pub mode: Option<Ipv4Mode>,
    #[orca(optional)]
    pub gateway: Option<String>,
    #[orca(optional)]
    pub dhcp: Option<Dhcp>,
    #[orca(default)]
    pub reserved: Vec<String>,
}

#[derive::orca_struct(eq, rename_all = "snake_case")]
#[orca(deny_unknown)]
pub struct RouterAdvertisement {
    pub server: String,
    #[orca(optional)]
    pub dns: Option<bool>,
}

#[derive::orca_struct(eq, rename_all = "snake_case")]
#[orca(deny_unknown)]
pub struct Ipv6 {
    pub prefix: String,
    #[orca(optional)]
    pub mode: Option<Ipv6Mode>,
    #[orca(optional)]
    pub ra: Option<RouterAdvertisement>,
    #[orca(optional)]
    pub ula: Option<String>,
}

#[derive::orca_struct(eq, rename_all = "snake_case")]
#[orca(deny_unknown)]
pub struct Dns {
    pub servers: Vec<String>,
    #[orca(default)]
    pub search: Vec<String>,
    #[orca(optional)]
    pub zone: Option<String>,
    #[orca(default)]
    pub upstream: Vec<String>,
}

#[derive::orca_struct(eq, rename_all = "snake_case")]
#[orca(deny_unknown)]
pub struct Ntp {
    pub servers: Vec<String>,
}

#[derive::orca_struct(eq, rename_all = "snake_case")]
#[orca(deny_unknown)]
pub struct Uplink {
    pub egress: String,
}

#[derive::orca_struct(copy, eq, rename_all = "kebab-case")]
pub enum AllowAll {
    Any,
    None,
}

#[derive::orca_struct(
    eq,
    verbatim,
    description = "`\"any\"`, `\"none\"`, or a list of workload, system or network names, each optionally narrowed to `name:port`."
)]
#[orca(untagged)]
pub enum Allow {
    All(AllowAll),
    Targets(Vec<AllowTarget>),
}

#[derive::orca_struct(eq, rename_all = "snake_case")]
#[orca(deny_unknown)]
pub struct NetworkPolicy {
    pub to: String,
    pub allow: Allow,
    #[orca(optional)]
    pub killswitch: Option<bool>,
}

#[derive::orca_struct(eq, rename_all = "snake_case")]
#[orca(deny_unknown)]
pub struct TunnelPortForward {
    pub enabled: bool,
    pub to: String,
}

#[derive::orca_struct(eq, rename_all = "snake_case")]
#[orca(deny_unknown)]
pub struct FleetNetwork {
    pub name: Slug,
    #[orca(optional)]
    pub description: Option<String>,
    #[orca(optional)]
    pub kind: Option<NetworkKind>,
    #[orca(optional)]
    pub vlan: Option<Vlan>,
    #[orca(optional)]
    pub mtu: Option<u32>,
    #[orca(optional)]
    pub trust: Option<NetworkTrust>,
    #[orca(optional)]
    pub interface: Option<String>,
    #[orca(optional)]
    pub provider: Option<Slug>,
    #[orca(optional)]
    pub protocol: Option<String>,
    #[orca(optional)]
    pub terminates: Option<String>,
    #[orca(optional)]
    pub region: Option<String>,
    #[orca(optional)]
    pub credential: Option<CredentialDecl>,
    #[orca(optional)]
    pub port_forward: Option<TunnelPortForward>,
    #[orca(optional)]
    pub ipv4: Option<Ipv4>,
    #[orca(optional)]
    pub ipv6: Option<Ipv6>,
    #[orca(optional)]
    pub dns: Option<Dns>,
    #[orca(optional)]
    pub ntp: Option<Ntp>,
    #[orca(optional)]
    pub wan: Option<Uplink>,
    #[orca(default)]
    pub policy: Vec<NetworkPolicy>,
}

#[derive::orca_struct(eq, rename_all = "snake_case")]
#[orca(deny_unknown)]
pub struct AclTags {
    pub fleet: String,
    pub admin: String,
}

#[derive::orca_struct(eq, rename_all = "snake_case")]
#[orca(deny_unknown)]
pub struct Tailnet {
    pub name: Slug,
    pub kind: NetworkKind,
    pub magicdns: String,
    pub auth_key: SecretRefDecl,
    #[orca(optional)]
    pub acl_tags: Option<AclTags>,
}

#[derive::orca_struct(
    eq,
    rename_all = "snake_case",
    description = "`networks.toml`: every VLAN, tunnel and overlay, with subnets, DNS, DHCP and policies."
)]
#[orca(deny_unknown)]
pub struct NetworksFile {
    pub network: Vec<FleetNetwork>,
    #[orca(optional)]
    pub tailnet: Option<Tailnet>,
}

#[derive::orca_struct(copy, eq, rename_all = "kebab-case")]
pub enum PortMode {
    Access,
    Trunk,
}

#[derive::orca_struct(copy, eq, rename_all = "kebab-case")]
pub enum PortState {
    Used,
    Unused,
}

#[derive::orca_struct(copy, eq, rename_all = "kebab-case")]
pub enum DeviceKind {
    Switch,
    AccessPoint,
    PoeInjector,
    Client,
}

#[derive::orca_struct(eq, rename_all = "snake_case")]
#[orca(deny_unknown)]
pub struct TrunkVlans {
    pub native: String,
    #[orca(default)]
    pub tagged: Vec<String>,
}

#[derive::orca_struct(eq, rename_all = "snake_case")]
#[orca(deny_unknown)]
pub struct SystemInterfaceRef {
    pub system: String,
    pub interface: InterfaceName,
}

#[derive::orca_struct(eq, rename_all = "snake_case")]
#[orca(deny_unknown)]
pub struct SwitchPortRef {
    pub switch: String,
    pub port: PortName,
}

#[derive::orca_struct(eq, rename_all = "snake_case")]
#[orca(deny_unknown)]
pub struct DeviceRef {
    pub device: String,
    pub kind: DeviceKind,
    #[orca(optional)]
    pub via: Option<String>,
}

#[derive::orca_struct(
    eq,
    verbatim,
    description = "What a port is plugged into: a system interface, another switch's port, or a device."
)]
#[orca(untagged)]
pub enum Connects {
    System(SystemInterfaceRef),
    Switch(SwitchPortRef),
    Device(DeviceRef),
}

#[derive::orca_struct(eq, rename_all = "snake_case")]
#[orca(deny_unknown)]
pub struct SwitchPort {
    pub name: PortName,
    #[orca(optional)]
    pub state: Option<PortState>,
    #[orca(optional)]
    pub mode: Option<PortMode>,
    #[orca(optional)]
    pub vlan: Option<String>,
    #[orca(optional)]
    pub vlans: Option<TrunkVlans>,
    #[orca(optional)]
    pub connects: Option<Connects>,
    #[orca(optional)]
    pub speed: Option<String>,
    #[orca(optional)]
    pub poe: Option<String>,
}

#[derive::orca_struct(eq, rename_all = "snake_case")]
#[orca(deny_unknown)]
pub struct ConfigBackup {
    pub schedule: String,
    pub dataset: String,
}

#[derive::orca_struct(eq, rename_all = "snake_case")]
#[orca(deny_unknown)]
pub struct LockoutGuard {
    pub revert_after: String,
    pub keep_mgmt: Vec<String>,
}

#[derive::orca_struct(eq, rename_all = "snake_case")]
#[orca(deny_unknown)]
pub struct Switch {
    pub name: Slug,
    pub kind: Slug,
    pub os: String,
    pub model: String,
    pub role: String,
    pub managed_by: ManagedBy,
    pub credential: CredentialDecl,
    pub ups: String,
    #[orca(default)]
    pub route: Vec<RouteAddress>,
    #[orca(optional)]
    pub backup: Option<ConfigBackup>,
    #[orca(optional)]
    pub lockout: Option<LockoutGuard>,
    #[orca(default)]
    pub port: Vec<SwitchPort>,
}

#[derive::orca_struct(
    eq,
    rename_all = "snake_case",
    description = "`network/switches/<name>.toml`: one switch and every physical port on it."
)]
#[orca(deny_unknown)]
pub struct SwitchFile {
    pub switch: Switch,
}

#[derive::orca_struct(copy, eq, rename_all = "kebab-case")]
pub enum WifiSecurity {
    Wpa2,
    Wpa3,
    Wpa2Wpa3,
    Open,
}

#[derive::orca_struct(copy, eq, rename_all = "kebab-case")]
pub enum AllAccessPoints {
    All,
}

#[derive::orca_struct(
    eq,
    verbatim,
    description = "Which access points broadcast an SSID: `\"all\"` or a list of access point names."
)]
#[orca(untagged)]
pub enum BroadcastOn {
    All(AllAccessPoints),
    AccessPoints(Vec<String>),
}

#[derive::orca_struct(
    eq,
    rename_all = "snake_case",
    description = "An SSID a controller workload serves: the network it bridges to, its security, its passphrase and the access points that broadcast it."
)]
#[orca(deny_unknown)]
pub struct WirelessNetwork {
    pub name: Ssid,
    pub network: String,
    pub security: WifiSecurity,
    #[orca(optional)]
    pub passphrase: Option<SecretRefDecl>,
    pub broadcast_on: BroadcastOn,
}

#[derive::orca_struct(eq, rename_all = "snake_case")]
#[orca(deny_unknown)]
pub struct Wifi {
    #[orca(default)]
    pub ssid: Vec<WirelessNetwork>,
}

#[derive::orca_struct(copy, eq, rename_all = "kebab-case")]
pub enum RadioBand {
    #[serde(rename = "2.4ghz")]
    Band2g4,
    #[serde(rename = "5ghz")]
    Band5g,
    #[serde(rename = "6ghz")]
    Band6g,
}

#[derive::orca_struct(
    eq,
    rename_all = "snake_case",
    description = "Overrides for one radio; anything omitted stays the controller's choice."
)]
#[orca(deny_unknown)]
pub struct RadioOverride {
    pub band: RadioBand,
    #[orca(optional)]
    pub channel: Option<u16>,
    #[orca(optional)]
    pub width_mhz: Option<u16>,
    #[orca(optional)]
    pub power: Option<String>,
    #[orca(optional)]
    pub enabled: Option<bool>,
}

#[derive::orca_struct(eq, rename_all = "snake_case")]
#[orca(deny_unknown)]
pub struct AccessPoint {
    pub name: Slug,
    pub model: String,
    pub managed_by: ManagedBy,
    pub uplink: SwitchPortRef,
    pub ups: String,
    #[orca(default)]
    pub radio: Vec<RadioOverride>,
}

#[derive::orca_struct(
    eq,
    rename_all = "snake_case",
    description = "`network/access-points/<name>.toml`: one access point's hardware: model, controller, uplink, UPS and radio overrides. SSIDs live on the controller workload."
)]
#[orca(deny_unknown)]
pub struct AccessPointFile {
    pub access_point: AccessPoint,
}

#[derive::orca_struct(eq, rename_all = "snake_case")]
#[orca(deny_unknown)]
pub struct DevicePort {
    pub name: PortName,
    #[orca(optional)]
    pub connects: Option<Connects>,
}

#[derive::orca_struct(eq, rename_all = "snake_case")]
#[orca(deny_unknown)]
pub struct Device {
    pub name: Slug,
    pub kind: DeviceKind,
    #[orca(optional)]
    pub uplink: Option<SwitchPortRef>,
    pub ups: String,
    #[orca(default)]
    pub port: Vec<DevicePort>,
}

#[derive::orca_struct(
    eq,
    rename_all = "snake_case",
    description = "`network/devices/<name>.toml`: anything else on a port (an unmanaged switch, a client, a PoE injector)."
)]
#[orca(deny_unknown)]
pub struct DeviceFile {
    pub device: Device,
}

#[derive::orca_struct(
    copy,
    eq,
    rename_all = "kebab-case",
    description = "What a client is. `other` warns and asks for a precise kind; the deprecated `iot` reads as `sensor` and warns."
)]
pub enum ClientKind {
    Phone,
    Tablet,
    Laptop,
    Desktop,
    Watch,
    Wearable,
    Tv,
    MediaPlayer,
    GameConsole,
    Speaker,
    SmartDisplay,
    StreamingStick,
    Printer,
    Camera,
    Doorbell,
    Lock,
    Thermostat,
    Light,
    Plug,
    #[serde(alias = "iot")]
    Sensor,
    Hub,
    Appliance,
    Vacuum,
    AirPurifier,
    NetworkDevice,
    Server,
    Vm,
    Other,
}

#[derive::orca_struct(copy, eq, rename_all = "kebab-case")]
pub enum InterfaceKind {
    Wired,
    Wireless,
}

#[derive::orca_struct(
    eq,
    rename_all = "snake_case",
    description = "One of a client's interfaces: its MAC, the network it joins, an optional pinned IPv4 address and, when wired, the switch port it plugs into."
)]
#[orca(deny_unknown)]
pub struct ClientInterface {
    pub name: InterfaceName,
    pub kind: InterfaceKind,
    pub mac: MacAddr,
    pub network: String,
    #[orca(optional)]
    pub ipv4: Option<String>,
    #[orca(optional)]
    pub uplink: Option<SwitchPortRef>,
}

#[derive::orca_struct(eq, rename_all = "snake_case")]
#[orca(deny_unknown)]
pub struct ClientDevice {
    pub name: Slug,
    pub kind: ClientKind,
    #[orca(optional)]
    pub model: Option<String>,
    pub interface: Vec<ClientInterface>,
}

#[derive::orca_struct(
    eq,
    rename_all = "snake_case",
    description = "`network/clients/<name>.toml`: one client device orca does not manage, known by one or more interfaces, each with its own MAC, network and, when wired, uplink."
)]
#[orca(deny_unknown)]
pub struct ClientFile {
    pub client: ClientDevice,
}
